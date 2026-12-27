//! Platform operations shared by Chasm binaries.
use std::{fs, process::Command};

/// Native separators for string keys shared by directory scans, user
/// input and filesystem notifications.
pub fn path_key(path: &std::path::Path) -> std::borrow::Cow<'_, str> {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    if text.contains('/') {
        return text.replace('/', "\\").into();
    }
    text
}

pub fn home_dir() -> Option<std::path::PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .filter(|h| !h.is_empty())
        .map(Into::into)
}

/// The user's home as their account has it, whatever `HOME` says.
#[cfg(unix)]
pub fn account_home() -> Option<std::path::PathBuf> {
    account_path(|user| user.pw_dir)
}

/// The user's login shell as their account has it, whatever `SHELL` says.
#[cfg(unix)]
pub fn account_shell() -> Option<std::path::PathBuf> {
    account_path(|user| user.pw_shell)
}

/// The path `field` picks of the user's account, unless it is empty.
#[cfg(unix)]
fn account_path(field: fn(&libc::passwd) -> *mut libc::c_char) -> Option<std::path::PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: an all-zero passwd is valid.
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0; 16 << 10];
    let mut found = std::ptr::null_mut();
    // SAFETY: getpwuid_r writes only into `pwd` and `buf`, both sized as
    // passed, and points `found` at `pwd` or at nothing.
    let failed = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut found,
        )
    };
    let path = field(&pwd);
    if failed != 0 || found.is_null() || path.is_null() {
        return None;
    }
    // SAFETY: `path` is a string in `buf`, which is still there.
    let path = unsafe { CStr::from_ptr(path) }.to_bytes();
    (!path.is_empty()).then(|| OsStr::from_bytes(path).into())
}

#[cfg(unix)]
pub use fs::canonicalize;

#[cfg(windows)]
pub fn canonicalize(path: impl AsRef<std::path::Path>) -> std::io::Result<std::path::PathBuf> {
    dunce::canonicalize(path).map(plain_unc)
}

#[cfg(windows)]
fn plain_unc(path: std::path::PathBuf) -> std::path::PathBuf {
    let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\UNC\")) else {
        return path;
    };
    // dunce only checks drive paths. Validate every UNC component with
    // the same rules using a drive prefix of comparable length.
    let probe = std::path::PathBuf::from(format!(r"\\?\C:\{rest}"));
    if dunce::simplified(&probe) == probe {
        path
    } else {
        format!(r"\\{rest}").into()
    }
}

#[cfg(windows)]
#[test]
fn windows_paths() {
    use std::path::Path;
    assert_eq!(
        home_dir().unwrap(),
        Path::new(&std::env::var_os("USERPROFILE").unwrap())
    );
    assert_eq!(canonicalize(".").unwrap(), std::env::current_dir().unwrap());
    assert_eq!(
        plain_unc(r"\\?\UNC\host\share\dir".into()),
        Path::new(r"\\host\share\dir")
    );
    let special = Path::new(r"\\?\UNC\host\share\dir.");
    assert_eq!(plain_unc(special.into()), special);
}

pub fn binary(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

pub fn private_file() -> fs::OpenOptions {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg_attr(windows, allow(unused_mut))]
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    options
}

pub fn private_dir() -> fs::DirBuilder {
    #[cfg(unix)]
    use std::os::unix::fs::DirBuilderExt;
    #[cfg_attr(windows, allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder
}

/// Creates `dir` and its parents, and lets only the user into `dir`, also if
/// it was there.
pub fn ensure_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            let _ = rustix::process::setsid();
            Ok(())
        });
    }
}

#[cfg(windows)]
pub fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(unix)]
pub fn process_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: signal zero checks existence without delivering a signal.
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: a successful open owns one handle until CloseHandle.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        alive
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Signal {
    Interrupt,
    Hangup,
    Terminate,
    Kill,
}
impl Signal {
    pub fn from_raw(sig: i32) -> Option<Self> {
        [Self::Interrupt, Self::Hangup, Self::Terminate, Self::Kill]
            .into_iter()
            .find(|s| s.raw() == sig)
    }
}
#[cfg(unix)]
impl Signal {
    pub fn raw(self) -> i32 {
        match self {
            Self::Interrupt => libc::SIGINT,
            Self::Hangup => libc::SIGHUP,
            Self::Terminate => libc::SIGTERM,
            Self::Kill => libc::SIGKILL,
        }
    }
}

#[test]
fn current_process_is_alive() {
    assert!(process_alive(std::process::id()));
    assert!(!process_alive(0));
}

#[cfg(windows)]
pub(crate) fn channel_dirs(
    local: &std::path::Path,
    channel: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let data = local.join("chasm").join(channel);
    let runtime = data.join("runtime");
    (data, runtime)
}

#[cfg(windows)]
impl Signal {
    /// POSIX signal numbers carried by the shim protocol, never Win32 process IDs.
    pub fn raw(self) -> i32 {
        match self {
            Self::Hangup => 1,
            Self::Interrupt => 2,
            Self::Kill => 9,
            Self::Terminate => 15,
        }
    }
}

#[cfg(windows)]
mod windows;
#[cfg(unix)]
pub use std::os::unix::fs::{FileExt, MetadataExt};
#[cfg(windows)]
pub use windows::{FileExt, MetadataExt, file_identity};

#[cfg(unix)]
pub fn file_identity(path: &std::path::Path) -> std::io::Result<(u64, u64)> {
    path.metadata().map(|m| (m.dev(), m.ino()))
}

/// Flush directory entries on systems that permit syncing a directory.
/// Windows callers flush file contents before renaming.
pub fn sync_dir(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return fs::File::open(path)?.sync_all();
    #[cfg(windows)]
    {
        let _ = path;
        Ok(())
    }
}

/// Makes `to`, which must not exist, a copy of `src` as it is now that
/// shares its blocks on disk (a clone on APFS, a reflink on Btrfs and XFS),
/// and returns it open for reading and writing. A later write to either file
/// leaves the other as it was. The copy is readable by its owner alone.
///
/// Fails with [`Unsupported`](std::io::ErrorKind::Unsupported) where the
/// file system can't, or the two are on different ones, leaving nothing at
/// `to`.
pub fn clone_file(src: &fs::File, to: &std::path::Path) -> std::io::Result<fs::File> {
    #[cfg(target_os = "macos")]
    {
        use rustix::fs::{CWD, CloneFlags, fclonefileat};
        use std::os::unix::fs::PermissionsExt;
        fclonefileat(src, CWD, to, CloneFlags::empty()).map_err(cannot_clone)?;
        // It has the mode of `src` until now.
        let opened = fs::set_permissions(to, fs::Permissions::from_mode(0o600))
            .and_then(|()| fs::File::options().read(true).write(true).open(to));
        if opened.is_err() {
            let _ = fs::remove_file(to);
        }
        opened
    }
    #[cfg(target_os = "linux")]
    {
        let file = private_file()
            .read(true)
            .write(true)
            .create_new(true)
            .open(to)?;
        match rustix::fs::ioctl_ficlone(&file, src) {
            Ok(()) => Ok(file),
            Err(e) => {
                let _ = fs::remove_file(to);
                Err(cannot_clone(e))
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (src, to);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// `e` of a failed clone, as `Unsupported` if it says that the file system
/// can't: Linux has several ways to.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn cannot_clone(e: rustix::io::Errno) -> std::io::Error {
    use rustix::io::Errno;
    // Two names of one number on Linux.
    if e == Errno::NOTSUP || e == Errno::OPNOTSUPP {
        return std::io::ErrorKind::Unsupported.into();
    }
    match e {
        Errno::XDEV | Errno::INVAL | Errno::NOTTY | Errno::NOSYS => {
            std::io::ErrorKind::Unsupported.into()
        }
        e => e.into(),
    }
}

/// The bytes the user can still write on the file system `path` is on, if it
/// tells.
pub fn free_bytes(path: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let stat = rustix::fs::statvfs(path).ok()?;
        Some(stat.f_bavail.saturating_mul(stat.f_frsize))
    }
    #[cfg(windows)]
    {
        windows::free_bytes(path)
    }
}

/// Keeps what is read of and written to `file` from here on out of memory
/// where the system can, so that reading it back reads the disk, and reading
/// a lot leaves other files in memory. Synced writes only, on Linux.
pub fn uncached(file: &fs::File) {
    #[cfg(target_os = "macos")]
    let _ = rustix::fs::fcntl_nocache(file, true);
    #[cfg(target_os = "linux")]
    let _ = rustix::fs::fadvise(file, 0, None, rustix::fs::Advice::DontNeed);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = file;
}

/// Whether the machine runs on its battery.
pub fn on_battery() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::on_battery()
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(supplies) = fs::read_dir("/sys/class/power_supply") else {
            return false;
        };
        supplies.flatten().any(|supply| {
            let is = |name: &str, value: &str| {
                fs::read_to_string(supply.path().join(name)).is_ok_and(|v| v.trim() == value)
            };
            // A mouse's or a keyboard's is of scope `Device`.
            is("type", "Battery") && is("status", "Discharging") && !is("scope", "Device")
        })
    }
    #[cfg(windows)]
    {
        windows::on_battery()
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> *const c_void;
        fn IOPSGetProvidingPowerSourceType(info: *const c_void) -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringGetCString(s: *const c_void, to: *mut c_char, len: isize, encoding: u32) -> u8;
        fn CFRelease(cf: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;

    pub fn on_battery() -> bool {
        let mut name = [0; 64];
        // SAFETY: `info` is released once, after the string it owns was
        // copied into `name`, whose length is passed.
        let copied = unsafe {
            let info = IOPSCopyPowerSourcesInfo();
            if info.is_null() {
                return false;
            }
            let of = IOPSGetProvidingPowerSourceType(info);
            let copied = !of.is_null()
                && CFStringGetCString(of, name.as_mut_ptr(), name.len() as isize, UTF8) != 0;
            CFRelease(info);
            copied
        };
        // SAFETY: CFStringGetCString ended it with a NUL.
        copied && unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) } == c"Battery Power"
    }
}

/// This thread's disk access at the lowest priority while it lives, so that
/// reading a lot doesn't slow what the user is doing; the priority before
/// after. Does nothing where a thread has none.
pub struct ThrottledDisk {
    #[cfg(target_os = "macos")]
    before: libc::c_int,
}

#[cfg(target_os = "macos")]
mod iopolicy {
    // From <sys/resource.h>.
    pub const IOPOL_TYPE_DISK: libc::c_int = 0;
    pub const IOPOL_SCOPE_THREAD: libc::c_int = 1;
    pub const IOPOL_THROTTLE: libc::c_int = 3;
    unsafe extern "C" {
        pub fn setiopolicy_np(
            iotype: libc::c_int,
            scope: libc::c_int,
            policy: libc::c_int,
        ) -> libc::c_int;
        pub fn getiopolicy_np(iotype: libc::c_int, scope: libc::c_int) -> libc::c_int;
    }
}

impl ThrottledDisk {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        #[cfg(target_os = "macos")]
        {
            use iopolicy::*;
            // SAFETY: no preconditions; they affect only the calling thread.
            let before = unsafe { getiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD) };
            unsafe { setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_THROTTLE) };
            Self { before }
        }
        #[cfg(not(target_os = "macos"))]
        Self {}
    }
}

impl Drop for ThrottledDisk {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if self.before >= 0 {
            use iopolicy::*;
            // SAFETY: as in `new`.
            unsafe { setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, self.before) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Beside the test binary: a build directory is more often on a file
    /// system that clones than the temporary one.
    fn dir() -> tempfile::TempDir {
        let exe = std::env::current_exe().unwrap();
        tempfile::tempdir_in(exe.parent().unwrap()).unwrap()
    }

    #[test]
    fn a_clone_is_the_file_as_it_was_and_owner_only() {
        let tmp = dir();
        let (from, to) = (tmp.path().join("from"), tmp.path().join("to"));
        fs::write(&from, b"one\n").unwrap();
        let src = fs::File::open(&from).unwrap();
        let mut clone = match clone_file(&src, &to) {
            Ok(clone) => clone,
            Err(e) => {
                assert_eq!(e.kind(), std::io::ErrorKind::Unsupported, "{e}");
                assert!(!to.exists());
                return;
            }
        };
        let mut writer = fs::File::options().append(true).open(&from).unwrap();
        writer.write_all(b"two\n").unwrap();
        let mut text = String::new();
        clone.read_to_string(&mut text).unwrap();
        assert_eq!(text, "one\n");
        clone.set_len(2).unwrap();
        assert_eq!(fs::read(&from).unwrap(), b"one\ntwo\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(to.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Never over a file.
        let e = clone_file(&src, &to).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).unwrap(), b"on");
    }
}
