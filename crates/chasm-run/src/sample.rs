//! macOS process queries for sampling what processes use: the process
//! table, each process's CPU time, memory footprint, session, working
//! directory and arguments, and the host's memory. Nothing is signalled.

use std::ffi::CStr;
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::path::PathBuf;
use std::sync::OnceLock;

/// A process of the table [`processes`] reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub uid: u32,
    pub pgid: i32,
    /// The foreground process group of its controlling terminal; 0 without
    /// one.
    pub tpgid: i32,
    /// Start time in microseconds since the Unix epoch.
    pub start_us: u64,
    pub zombie: bool,
    /// The kernel's short name for it: its executable's, up to 32 bytes.
    pub name: String,
}

/// Every process on the system the kernel describes to this user.
pub fn processes() -> io::Result<Vec<Proc>> {
    Ok(crate::procs::all_pids()?
        .into_iter()
        .filter(|&pid| pid > 1)
        .filter_map(read)
        .collect())
}

fn read(pid: i32) -> Option<Proc> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: `info` is valid for `size` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: the kernel filled all `size` bytes.
    let info = unsafe { info.assume_init() };
    let name = match text(&info.pbi_name) {
        [] => text(&info.pbi_comm),
        name => name,
    };
    Some(Proc {
        pid,
        ppid: info.pbi_ppid as i32,
        uid: info.pbi_uid,
        pgid: info.pbi_pgid as i32,
        tpgid: info.e_tpgid as i32,
        start_us: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
        zombie: info.pbi_status == libc::SZOMB,
        name: String::from_utf8_lossy(name).into_owned(),
    })
}

/// When `pid` started, in microseconds since the Unix epoch, or `None` if
/// it is gone: with the pid, which process it is.
pub fn start_us(pid: i32) -> Option<u64> {
    read(pid).map(|p| p.start_us)
}

/// The bytes of a C string in a fixed array, up to its NUL or the array's
/// end.
fn text(array: &[libc::c_char]) -> &[u8] {
    // SAFETY: a C char array is bytes.
    let bytes = unsafe { std::slice::from_raw_parts(array.as_ptr().cast::<u8>(), array.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

/// The session of `pid`, or `None` if it is gone.
pub fn sid(pid: i32) -> Option<i32> {
    // SAFETY: no preconditions.
    let sid = unsafe { libc::getsid(pid) };
    (sid > 0).then_some(sid)
}

/// What a process has used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// CPU time it ran, user and system, in nanoseconds.
    pub cpu_ns: u64,
    /// CPU time of the children it has reaped, in nanoseconds.
    pub child_cpu_ns: u64,
    /// Physical footprint in bytes, as Activity Monitor's Memory column.
    pub footprint: u64,
}

/// What `pid` has used, or `None` if it is gone or not this user's.
pub fn usage(pid: i32) -> Option<Usage> {
    let mut info = MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `info` is valid for a `rusage_info_v2`, the flavor asked.
    let rc = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: the kernel filled it.
    let info = unsafe { info.assume_init() };
    Some(Usage {
        cpu_ns: ticks_ns(info.ri_user_time.saturating_add(info.ri_system_time)),
        child_cpu_ns: ticks_ns(
            info.ri_child_user_time
                .saturating_add(info.ri_child_system_time),
        ),
        footprint: info.ri_phys_footprint,
    })
}

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

// Declared here: `libc` deprecates its own declarations of these.
unsafe extern "C" {
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
    fn mach_host_self() -> libc::mach_port_t;
}

/// Mach absolute time units, as `proc_pid_rusage` counts CPU time, in
/// nanoseconds.
fn ticks_ns(ticks: u64) -> u64 {
    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: `info` is writable.
        let rc = unsafe { mach_timebase_info(&raw mut info) };
        if rc == 0 && info.numer > 0 && info.denom > 0 {
            (info.numer, info.denom)
        } else {
            (1, 1)
        }
    });
    (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64
}

/// The working directory of `pid`, or `None` if it is gone, not this
/// user's, or has none the kernel can name.
pub fn cwd(pid: i32) -> Option<PathBuf> {
    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = size_of::<libc::proc_vnodepathinfo>() as i32;
    // SAFETY: `info` is valid for `size` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: the kernel filled all `size` bytes.
    let info = unsafe { info.assume_init() };
    let path = std::str::from_utf8(text(info.pvi_cdir.vip_path.as_flattened())).ok()?;
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Reads processes' arguments, reusing one buffer.
pub struct ArgsReader {
    buf: Vec<u8>,
}

impl ArgsReader {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            buf: vec![0; crate::procs::argmax()?],
        })
    }

    /// The arguments of `pid`, its program first, or `None` if they can't
    /// be read: it is gone or not this user's.
    pub fn args(&mut self, pid: i32) -> Option<Vec<String>> {
        let buf = crate::procs::procargs(pid, &mut self.buf)?;
        let (args, _) = crate::procs::split_procargs(buf)?;
        Some(
            args.into_iter()
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect(),
        )
    }
}

/// How short of memory the host is, as the kernel reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warning,
    Critical,
}

/// `kern.memorystatus_vm_pressure_level`, or `None` if it can't be read.
pub fn memory_pressure() -> Option<Pressure> {
    match sysctl_int::<i32>(c"kern.memorystatus_vm_pressure_level")? {
        1 => Some(Pressure::Normal),
        2 => Some(Pressure::Warning),
        4 => Some(Pressure::Critical),
        _ => None,
    }
}

/// The host's physical memory in bytes (`hw.memsize`).
pub fn memory_size() -> Option<u64> {
    sysctl_int::<u64>(c"hw.memsize")
}

/// The host's memory in use, in bytes, as Activity Monitor's Memory Used
/// counts it: app memory (anonymous pages less purgeable ones), wired
/// memory and what the compressor holds.
pub fn memory_used() -> Option<u64> {
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    // One send right for the process's life: each call would add one.
    // SAFETY: no preconditions.
    let host = *HOST.get_or_init(|| unsafe { mach_host_self() });
    let mut stats = MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: `stats` is valid for `count` integers, as the flavor asks.
    let rc = unsafe {
        libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            stats.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if rc != libc::KERN_SUCCESS {
        return None;
    }
    // SAFETY: zeroed, then filled as far as the kernel knows the flavor.
    let stats = unsafe { stats.assume_init() };
    // SAFETY: a constant the kernel sets before the process runs.
    let page = unsafe { libc::vm_page_size } as u64;
    let pages = u64::from(
        stats
            .internal_page_count
            .saturating_sub(stats.purgeable_count),
    ) + u64::from(stats.wire_count)
        + u64::from(stats.compressor_page_count);
    Some(pages * page)
}

/// The host's logical CPUs (`hw.logicalcpu`).
pub fn logical_cpus() -> Option<u32> {
    sysctl_int::<i32>(c"hw.logicalcpu").and_then(|n| u32::try_from(n).ok())
}

fn sysctl_int<T: Copy + Default>(name: &CStr) -> Option<T> {
    let mut value = T::default();
    let mut len = size_of::<T>();
    // SAFETY: `value` is valid for `len` bytes and `name` is NUL-terminated.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut value).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len == size_of::<T>()).then_some(value)
}

/// Milliseconds on a clock that keeps counting while the Mac sleeps, from
/// an arbitrary start.
pub fn monotonic_ms() -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec * 1000 + ts.tv_nsec / 1_000_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_this_process() {
        let me = std::process::id() as i32;
        let table = processes().unwrap();
        let p = table.iter().find(|p| p.pid == me).expect("listed");
        assert!(!p.zombie);
        assert!(!p.name.is_empty());
        assert!(sid(me).is_some());
        // Burn a little CPU so it shows.
        let start = std::time::Instant::now();
        let mut x = 0u64;
        while start.elapsed() < std::time::Duration::from_millis(30) {
            x = x.wrapping_add(std::hint::black_box(1));
        }
        let u = usage(me).unwrap();
        assert!(u.cpu_ns >= 20_000_000, "{u:?} {x}");
        assert!(u.footprint > 0);
        assert_eq!(cwd(me), std::env::current_dir().ok());
        let args = ArgsReader::new().unwrap().args(me).unwrap();
        assert!(!args.is_empty());
        assert!(memory_size().unwrap() > 0);
        let used = memory_used().unwrap();
        assert!(used > 0 && used < memory_size().unwrap(), "{used}");
        assert!(logical_cpus().unwrap() > 0);
        assert!(memory_pressure().is_some());
    }
}
