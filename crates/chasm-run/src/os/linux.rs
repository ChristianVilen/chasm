//! The Linux kernel's answers, read from `/proc`.
//!
//! A process's start time is its `starttime` in clock ticks after boot, plus
//! the boot time `/proc/stat` gives in whole seconds. Both are the same in
//! every process until the wall clock is stepped, so start times read by
//! different processes compare equal, as recorded ones must; they are up to
//! a second early and only as fine as a tick.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::listen::{Listener, local};
use crate::procs::ArgsEnv;
use crate::sample::{Pressure, Proc, Usage};

/// `/proc/sys/kernel/random/boot_id`: changes on every boot.
pub fn boot_session_uuid() -> io::Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

/// When this boot started, in microseconds since the epoch, to the second.
pub fn boot_time_us() -> Option<u64> {
    boot_secs().map(|s| s * 1_000_000)
}

/// `btime` of `/proc/stat`, read once.
fn boot_secs() -> Option<u64> {
    static BOOT: OnceLock<Option<u64>> = OnceLock::new();
    *BOOT.get_or_init(|| {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        stat.lines()
            .find_map(|line| line.strip_prefix("btime "))
            .and_then(|s| s.trim().parse().ok())
    })
}

/// Clock ticks per second, as `/proc` counts times.
fn ticks_per_sec() -> u64 {
    static HZ: OnceLock<u64> = OnceLock::new();
    // SAFETY: no preconditions.
    *HZ.get_or_init(|| match unsafe { libc::sysconf(libc::_SC_CLK_TCK) } {
        n if n > 0 => n as u64,
        _ => 100,
    })
}

fn ticks_ns(ticks: u64) -> u64 {
    (u128::from(ticks) * 1_000_000_000 / u128::from(ticks_per_sec())) as u64
}

/// Every pid on the system.
pub fn all_pids() -> io::Result<Vec<i32>> {
    Ok(std::fs::read_dir("/proc")?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect())
}

/// The fields of `/proc/<pid>/stat` after the name, the first being the
/// state (field 3), and the name.
fn stat(pid: i32) -> Option<(String, Vec<String>)> {
    let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let raw = String::from_utf8_lossy(&raw);
    // The name is in parentheses and may hold spaces and parentheses itself.
    let open = raw.find('(')?;
    let close = raw.rfind(')')?;
    let name = raw.get(open + 1..close)?.to_owned();
    let fields = raw[close + 1..]
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    Some((name, fields))
}

/// Field `n` of `/proc/<pid>/stat`, counted from 1 as proc(5) does, from
/// the fields [`stat`] returns.
fn field<T: std::str::FromStr>(fields: &[String], n: usize) -> Option<T> {
    fields.get(n.checked_sub(3)?)?.parse().ok()
}

/// Whose `pid` is, as far as its user may look into it: its effective uid,
/// shown as the owner of the files in `/proc/<pid>`, unless it made itself
/// non-dumpable (as `sshd-session` and `ssh-agent` do; then they are
/// root's, though `/proc/<pid>` itself may not say so) or holds a
/// capability its user lacks (as `systemd --user` does). The kernel hides
/// such a process's working directory and environment from its user as
/// from anyone else, so it counts as root's.
fn euid(pid: i32) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    let path = format!("/proc/{pid}/status");
    let owner = std::fs::metadata(&path).ok()?.uid();
    let mine = *OWN_CAPS.get_or_init(|| permitted_caps("/proc/self/status").unwrap_or(0));
    let caps = permitted_caps(&path)?;
    Some(if caps & !mine != 0 { 0 } else { owner })
}

static OWN_CAPS: OnceLock<u64> = OnceLock::new();

/// The permitted capabilities in the process status at `path`.
fn permitted_caps(path: &str) -> Option<u64> {
    let status = std::fs::read_to_string(path).ok()?;
    let caps = status.lines().find_map(|l| l.strip_prefix("CapPrm:"))?;
    u64::from_str_radix(caps.trim(), 16).ok()
}

/// Process `pid` as the kernel describes it, or `None` if it is gone.
pub fn proc(pid: i32) -> Option<Proc> {
    let (name, fields) = stat(pid)?;
    let state = fields.first()?.as_str();
    let starttime: u64 = field(&fields, 22)?;
    let start_us = boot_secs()? * 1_000_000 + ticks_ns(starttime) / 1000;
    let tpgid: i32 = field(&fields, 8)?;
    Some(Proc {
        pid,
        ppid: field(&fields, 4)?,
        uid: euid(pid)?,
        pgid: field(&fields, 5)?,
        tpgid: tpgid.max(0),
        start_us,
        zombie: matches!(state, "Z" | "X"),
        name,
    })
}

/// The executable process `pid` runs.
pub fn exe_path(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The working directory of `pid`, or `None` if it is gone or not this
/// user's.
pub fn cwd(pid: i32) -> Option<PathBuf> {
    let path = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    (!path.as_os_str().is_empty()).then_some(path)
}

/// Whether reading the working directory of `pid` is refused. An exiting
/// process has released it before it becomes a zombie, and reading it then
/// fails as not found instead.
pub fn hides_cwd(pid: i32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
}

/// Reads processes' arguments and environments, reusing one buffer.
pub struct ArgsBuf {
    buf: Vec<u8>,
}

impl ArgsBuf {
    pub fn new() -> io::Result<Self> {
        Ok(Self { buf: Vec::new() })
    }

    /// The arguments and environment entries of `pid`, or `None` if they
    /// can't be read: it is gone or not this user's. The environment is the
    /// one it started with.
    pub fn read(&mut self, pid: i32) -> Option<ArgsEnv<'_>> {
        use std::io::Read;
        self.buf.clear();
        std::fs::File::open(format!("/proc/{pid}/cmdline"))
            .ok()?
            .read_to_end(&mut self.buf)
            .ok()?;
        let split = self.buf.len();
        std::fs::File::open(format!("/proc/{pid}/environ"))
            .ok()?
            .read_to_end(&mut self.buf)
            .ok()?;
        let (args, env) = self.buf.split_at(split);
        // A kernel thread has no arguments.
        let args = entries(args);
        (!args.is_empty()).then(|| (args, entries(env)))
    }
}

/// The NUL-terminated strings of `buf`.
fn entries(buf: &[u8]) -> Vec<&[u8]> {
    match buf.strip_suffix(&[0]).unwrap_or(buf) {
        [] => Vec::new(),
        b => b.split(|&c| c == 0).collect(),
    }
}

/// What `pid` has used, or `None` if it is gone or not this user's.
pub fn usage(pid: i32) -> Option<Usage> {
    // SAFETY: no preconditions.
    if euid(pid)? != unsafe { libc::geteuid() } {
        return None;
    }
    let (_, fields) = stat(pid)?;
    let ticks = |a, b| -> Option<u64> {
        Some(field::<u64>(&fields, a)?.saturating_add(field(&fields, b)?))
    };
    Some(Usage {
        cpu_ns: ticks_ns(ticks(14, 15)?),
        child_cpu_ns: ticks_ns(ticks(16, 17)?),
        footprint: resident(pid)?,
    })
}

/// The resident memory of `pid` in bytes, or `None` if it is gone.
pub fn resident(pid: i32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    Some(pages * u64::try_from(page).ok()?)
}

/// How short of memory the host is, from the share of the last ten seconds
/// some or all tasks stalled on it (`/proc/pressure/memory`).
pub fn memory_pressure() -> Option<Pressure> {
    let psi = std::fs::read_to_string("/proc/pressure/memory").ok()?;
    let avg10 = |kind: &str| -> Option<f64> {
        let line = psi.lines().find(|l| l.starts_with(kind))?;
        line.split_whitespace()
            .find_map(|f| f.strip_prefix("avg10="))?
            .parse()
            .ok()
    };
    Some(if avg10("full")? >= 10.0 {
        Pressure::Critical
    } else if avg10("some")? >= 10.0 {
        Pressure::Warning
    } else {
        Pressure::Normal
    })
}

/// A `/proc/meminfo` value in bytes.
fn meminfo(key: &str) -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let rest = info
        .lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
    let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
    Some(kib * 1024)
}

/// The host's physical memory in bytes.
pub fn memory_size() -> Option<u64> {
    meminfo("MemTotal")
}

/// The host's memory in use, in bytes: all of it but what is available to
/// start new work without swapping.
pub fn memory_used() -> Option<u64> {
    Some(memory_size()?.saturating_sub(meminfo("MemAvailable")?))
}

/// The host's online logical CPUs.
pub fn logical_cpus() -> Option<u32> {
    // SAFETY: no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    u32::try_from(n).ok().filter(|&n| n > 0)
}

/// `CLOCK_BOOTTIME`, which keeps counting while the machine sleeps.
pub const MONOTONIC_CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;

/// `TCP_LISTEN` in the `st` column of `/proc/net/tcp`.
const TCP_LISTEN: &str = "0A";

/// Reads processes' listening ports.
#[derive(Default)]
pub struct ListenReader;

impl ListenReader {
    /// The ports `pid` listens on, in no order and possibly repeated;
    /// `None` if its descriptors can't be read: it is gone or not this
    /// user's.
    pub fn listeners(&mut self, pid: i32) -> Option<Vec<Listener>> {
        let mut inodes = Vec::new();
        for fd in std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let target = target.as_os_str().as_bytes();
            if let Some(inode) = target
                .strip_prefix(b"socket:[")
                .and_then(|t| t.strip_suffix(b"]"))
                .and_then(|t| std::str::from_utf8(t).ok()?.parse::<u64>().ok())
            {
                inodes.push(inode);
            }
        }
        let mut out = Vec::new();
        if inodes.is_empty() {
            return Some(out);
        }
        // The tables of the process's own network namespace.
        for table in ["tcp", "tcp6"] {
            let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/net/{table}")) else {
                continue;
            };
            out.extend(
                text.lines()
                    .skip(1)
                    .filter_map(|line| tcp_listener(line, &inodes)),
            );
        }
        Some(out)
    }
}

/// The listener a line of `/proc/net/tcp{,6}` describes, if it is one of
/// `inodes` listening on a loopback or wildcard address.
fn tcp_listener(line: &str, inodes: &[u64]) -> Option<Listener> {
    let cols: Vec<&str> = line.split_whitespace().collect();
    if *cols.get(3)? != TCP_LISTEN || !inodes.contains(&cols.get(9)?.parse().ok()?) {
        return None;
    }
    let (addr, port) = cols.get(1)?.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let addr = hex_addr(addr)?;
    (port != 0 && local(addr)).then_some(Listener { port, addr })
}

/// An address as `/proc/net/tcp{,6}` prints it: its bytes in 32-bit words,
/// each in hex as the host reads it.
fn hex_addr(hex: &str) -> Option<IpAddr> {
    let mut bytes = Vec::with_capacity(16);
    for i in (0..hex.len()).step_by(8) {
        let word = u32::from_str_radix(hex.get(i..i + 8)?, 16).ok()?;
        bytes.extend(word.to_ne_bytes());
    }
    match bytes.len() {
        4 => Some(IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(bytes).ok()?))),
        16 => {
            let v6 = Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?);
            Some(match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_spaces_and_parentheses_is_read_whole() {
        // Field 3 onward follow the last parenthesis.
        let raw = "42 (a (b) c) S 1 42 42 0 -1";
        let close = raw.rfind(')').unwrap();
        let fields: Vec<String> = raw[close + 1..]
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        assert_eq!(&raw[raw.find('(').unwrap() + 1..close], "a (b) c");
        assert_eq!(field::<i32>(&fields, 4), Some(1));
        assert_eq!(field::<i32>(&fields, 8), Some(-1));
    }

    #[test]
    fn addresses_read_as_the_host_prints_them() {
        let v4 = u32::from_ne_bytes([127, 0, 0, 1]);
        assert_eq!(
            hex_addr(&format!("{v4:08X}")),
            Some(Ipv4Addr::LOCALHOST.into())
        );
        let words: String = Ipv6Addr::LOCALHOST
            .octets()
            .chunks(4)
            .map(|w| format!("{:08X}", u32::from_ne_bytes(w.try_into().unwrap())))
            .collect();
        assert_eq!(hex_addr(&words), Some(Ipv6Addr::LOCALHOST.into()));
        assert_eq!(hex_addr("00000000"), Some(Ipv4Addr::UNSPECIFIED.into()));
    }
}
