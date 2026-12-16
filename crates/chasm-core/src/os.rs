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
