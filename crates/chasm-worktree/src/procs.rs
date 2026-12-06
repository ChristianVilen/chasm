//! Processes whose working directory is inside a directory, read with
//! `proc_pidinfo` on macOS. Nothing is signalled.

use std::ffi::CStr;
use std::mem::{MaybeUninit, size_of};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A process found working in a worktree.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Process {
    pub pid: i32,
    /// Microseconds since the epoch; with `pid`, names the process even
    /// after its pid is reused.
    pub start_us: u64,
    pub name: String,
    pub cwd: PathBuf,
}

/// This user's live processes whose working directory is `dir` or below
/// it, `dir` being canonical. This process and its children are left out:
/// chasmd's own git commands come and go. `complete` is false if some
/// process couldn't be read.
pub fn working_in(dir: &Path) -> (Vec<Process>, bool) {
    let me = std::process::id() as i32;
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    let Some(pids) = all_pids() else {
        return (Vec::new(), false);
    };
    let mut found = Vec::new();
    let mut complete = true;
    for pid in pids.into_iter().filter(|&p| p > 1 && p != me) {
        let Some(info) = bsd_info(pid) else {
            continue;
        };
        if info.pbi_uid != uid || info.pbi_status == libc::SZOMB || info.pbi_ppid as i32 == me {
            continue;
        }
        let Some(cwd) = cwd(pid) else {
            // Gone since, or not ours to read.
            complete &= bsd_info(pid).is_none();
            continue;
        };
        if !cwd.starts_with(dir) {
            continue;
        }
        // SAFETY: pbi_name is a NUL-terminated array.
        let name = unsafe { CStr::from_ptr(info.pbi_name.as_ptr()) };
        let name = if name.is_empty() {
            // SAFETY: as above.
            unsafe { CStr::from_ptr(info.pbi_comm.as_ptr()) }
        } else {
            name
        };
        found.push(Process {
            pid,
            start_us: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            name: name.to_string_lossy().into_owned(),
            cwd,
        });
    }
    found.sort();
    (found, complete)
}

/// When process `pid` started, in microseconds since the epoch; `None`
/// if there is no such process.
pub fn start_us(pid: i32) -> Option<u64> {
    let info = bsd_info(pid)?;
    (info.pbi_status != libc::SZOMB)
        .then(|| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

fn all_pids() -> Option<Vec<i32>> {
    // SAFETY: a null buffer asks for the number of pids.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count < 0 {
        return None;
    }
    let mut pids = vec![0i32; count as usize + 256];
    let size = (pids.len() * size_of::<i32>()) as i32;
    // SAFETY: `pids` is valid for `size` bytes.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    if n < 0 {
        return None;
    }
    pids.truncate(n as usize);
    Some(pids)
}

fn bsd_info(pid: i32) -> Option<libc::proc_bsdinfo> {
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
    // SAFETY: the kernel filled all `size` bytes.
    (n == size).then(|| unsafe { info.assume_init() })
}

fn cwd(pid: i32) -> Option<PathBuf> {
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
    // SAFETY: vip_path is a NUL-terminated array.
    let path = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
    let path = path.to_str().ok()?;
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn finds_a_process_working_below_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(dir.path()).unwrap();
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        // Not a child of this process: the shell's child is reparented.
        let out = Command::new("sh")
            .current_dir(&sub)
            .args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!"])
            .output()
            .unwrap();
        let pid: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        // The forked shell execs sleep a moment later.
        let mut found = Vec::new();
        for _ in 0..100 {
            found = working_in(&dir).0;
            if found.iter().any(|p| p.pid == pid && p.name == "sleep") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // SAFETY: the pid is the sleep this test started.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let p = found
            .iter()
            .find(|p| p.pid == pid)
            .expect("the sleep is found");
        assert_eq!(p.cwd, sub);
        assert_eq!(p.name, "sleep");
        assert!(working_in(&dir.join("other")).0.is_empty());
    }
}
