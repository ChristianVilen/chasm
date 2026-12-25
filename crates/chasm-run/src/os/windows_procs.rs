//! Each run has a named job. Only the shim holds a persistent handle.
use crate::session_dir::ChildInfo;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, JobObjects::*, Registry::*, Threading::*},
};

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn name(token: &str) -> Vec<u16> {
    format!("Local\\chasm-run-{token}\0")
        .encode_utf16()
        .collect()
}

#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    /// Keep a private job for the lifetime of the shim. Its children
    /// inherit membership at creation, including the interval before
    /// assignment to the separately terminable run job.
    pub fn protect_shim() -> io::Result<()> {
        static GUARD: std::sync::OnceLock<Job> = std::sync::OnceLock::new();
        let guard = Self::new(None)?;
        // SAFETY: the pseudo handle refers to the current process. The
        // guard handle must stay open until the OS tears the shim down.
        check(unsafe { AssignProcessToJobObject(guard.0.as_raw_handle(), GetCurrentProcess()) })?;
        GUARD.set(guard).expect("one run per shim");
        Ok(())
    }

    /// Assign before any child code can spawn outside the job.
    pub fn spawn(cmd: &mut std::process::Command) -> io::Result<(Self, std::process::Child)> {
        let job = Self::new(None)?;
        let mut child =
            chasm_core::spawn::spawn_with_flags(cmd, CREATE_SUSPENDED | CREATE_NO_WINDOW)?;
        if let Err(e) = job.assign(&child).and_then(|_| resume(&child)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok((job, child))
    }

    pub fn create(token: &str) -> io::Result<Self> {
        Self::new(Some(name(token)))
    }

    fn new(name: Option<Vec<u16>>) -> io::Result<Self> {
        // SAFETY: null security attributes give a non-inheritable handle.
        // The limits are initialized and the buffer has the indicated size.
        unsafe {
            let raw = CreateJobObjectW(
                std::ptr::null(),
                name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
            );
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let existing = name.is_some() && GetLastError() == ERROR_ALREADY_EXISTS;
            let job = Self(OwnedHandle::from_raw_handle(raw));
            if existing {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            check(SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ))?;
            Ok(job)
        }
    }

    fn open(token: &str) -> io::Result<Option<Self>> {
        // JOB_OBJECT_QUERY | JOB_OBJECT_TERMINATE
        // SAFETY: the name is nul terminated and a successful open transfers ownership.
        unsafe {
            let raw = OpenJobObjectW(0x0004 | 0x0008, 0, name(token).as_ptr());
            if raw.is_null() {
                let err = io::Error::last_os_error();
                return if err.kind() == io::ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(err)
                };
            }
            Ok(Some(Self(OwnedHandle::from_raw_handle(raw))))
        }
    }

    pub fn assign(&self, child: &impl AsRawHandle) -> io::Result<()> {
        // SAFETY: both handles are borrowed for this call.
        check(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) })
    }

    pub fn terminate(&self) -> io::Result<()> {
        // SAFETY: the job remains open through termination.
        check(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })
    }

    fn members(&self) -> io::Result<Vec<i32>> {
        // Two DWORD counts followed by a variable array of ULONG_PTRs.
        let header = 8 / size_of::<usize>();
        let mut buf = vec![0usize; header + 32];
        loop {
            // SAFETY: the buffer is pointer-aligned and sized in bytes.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    buf.as_mut_ptr().cast(),
                    size_of_val(buf.as_slice()) as u32,
                    std::ptr::null_mut(),
                )
            };
            if ok != 0 {
                // SAFETY: the second DWORD is NumberOfProcessIdsInList.
                let count = unsafe { *buf.as_ptr().cast::<u32>().add(1) } as usize;
                return Ok(buf[header..header + count]
                    .iter()
                    .map(|&id| id as i32)
                    .collect());
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(err);
            }
            buf.resize(buf.len() * 2, 0);
        }
    }
}

/// A CREATE_SUSPENDED process has one primary thread. std retains its
/// handle privately, so open that thread while the child is still held.
pub fn resume(child: &std::process::Child) -> io::Result<()> {
    // SAFETY: snapshot and thread handles are owned, and the entry carries
    // the size of its writable buffer.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = OwnedHandle::from_raw_handle(raw);
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut ok = Thread32First(snapshot.as_raw_handle(), &mut entry);
        while ok != 0 {
            if entry.th32OwnerProcessID == child.id() {
                let raw = OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.th32ThreadID,
                );
                if raw.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let thread = OwnedHandle::from_raw_handle(raw);
                if GetProcessIdOfThread(thread.as_raw_handle()) != child.id() {
                    return Err(io::ErrorKind::NotFound.into());
                }
                return match ResumeThread(thread.as_raw_handle()) {
                    1 => Ok(()),
                    u32::MAX => Err(io::Error::last_os_error()),
                    count => Err(io::Error::other(format!(
                        "unexpected suspend count {count}"
                    ))),
                };
            }
            ok = Thread32Next(snapshot.as_raw_handle(), &mut entry);
        }
        Err(io::Error::last_os_error())
    }
}

use crate::{os::unsupported, sample::Proc};
use chasm_core::channel::ChannelPaths;
use std::{io, time::Duration};

pub const STOP_GRACE: Duration = Duration::from_secs(3);
#[derive(Clone, Copy, Debug)]
pub struct Stop {
    pub pid: i32,
    pub start_us: u64,
    pub ask: i32,
}
pub struct ChannelGuard;
impl ChannelGuard {
    pub fn new(_: ChannelPaths) -> Self {
        Self
    }
}
pub fn boot_session_uuid() -> io::Result<String> {
    let mut id = 0u32;
    let mut size = 4;
    // SAFETY: only a DWORD can be returned into the four-byte buffer.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows_sys::w!(
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters"
            ),
            windows_sys::w!("BootId"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut id).cast(),
            &mut size,
        )
    };
    // Job names include a random run token and cannot survive reboot.
    Ok(if result == ERROR_SUCCESS {
        format!("windows-{id}")
    } else {
        "windows".into()
    })
}
pub fn boot_time_us() -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    (now.as_micros() as u64).checked_sub(crate::sample::monotonic_ms() as u64 * 1000)
}
pub fn earliest_start_us(wall_us: u64) -> u64 {
    wall_us.saturating_sub(1_000_000)
}

/// When a process whose recorded start is `start_us` started by the wall
/// clock, in Unix milliseconds. Windows records starts by the wall clock.
pub fn started_wall_ms(start_us: u64) -> i64 {
    (start_us / 1000) as i64
}
fn tree(table: &[Proc], root: &Proc, spare: &impl Fn(&Proc) -> bool) -> Vec<Proc> {
    let mut found = vec![root.clone()];
    let mut i = 0;
    while i < found.len() {
        for p in table {
            // Parent IDs survive their owner and can be reused.
            if p.ppid == found[i].pid
                && p.start_us >= found[i].start_us
                && !found.iter().any(|q| q.pid == p.pid)
                && !spare(p)
            {
                found.push(p.clone());
            }
        }
        i += 1;
    }
    found
}

pub fn descendants(root: i32) -> io::Result<Vec<Proc>> {
    if root <= 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let table = crate::sample::processes()?;
    let Some(p) = table.iter().find(|p| p.pid == root) else {
        return Ok(vec![]);
    };
    Ok(tree(&table, p, &|_| false).into_iter().skip(1).collect())
}

fn open_process(pid: i32, access: u32) -> Option<OwnedHandle> {
    if pid <= 1 {
        return None;
    }
    // SAFETY: OpenProcess transfers a non-null handle to the caller.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | access, 0, pid as u32);
        (!handle.is_null()).then(|| OwnedHandle::from_raw_handle(handle))
    }
}

fn matching_handle(p: &Proc, access: u32) -> Option<OwnedHandle> {
    if p.pid == std::process::id() as i32 || p.start_us == 0 {
        return None;
    }
    let handle = open_process(p.pid, access | PROCESS_SYNCHRONIZE)?;
    (crate::os::handle_creation(&handle) == Some(p.start_us) && running(&handle)).then_some(handle)
}

fn running(handle: &OwnedHandle) -> bool {
    // SAFETY: matching_handle requests synchronization rights.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

pub fn signal_stray(p: &Proc, sig: i32) -> bool {
    let Some(handle) = matching_handle(p, if sig == 0 { 0 } else { PROCESS_TERMINATE }) else {
        return false;
    };
    // SAFETY: the creation time was verified on this handle.
    sig == 0 || unsafe { TerminateProcess(handle.as_raw_handle(), 1) != 0 }
}

pub fn stop_trees(
    roots: &[Stop],
    spare: impl Fn(&Proc) -> bool,
    grace: Duration,
) -> io::Result<(Vec<i32>, Vec<i32>)> {
    if roots.is_empty() {
        return Ok((vec![], vec![]));
    }
    let table = crate::sample::processes()?;
    let spare = |p: &Proc| p.pid == std::process::id() as i32 || spare(p);
    let mut found = vec![];
    let mut held = std::collections::BTreeMap::new();
    for root in roots {
        if let Some(p) = table
            .iter()
            .find(|p| p.pid == root.pid && p.start_us == root.start_us)
            && !spare(p)
            && let Some(handle) = matching_handle(p, 0)
        {
            found.push(p.pid);
            held.insert(p.pid, (p.clone(), handle));
        }
    }
    if held.is_empty() {
        return Ok((found, vec![]));
    }
    let start = std::time::Instant::now();
    loop {
        // Keep parent IDs pinned even after termination. Verify each new
        // child's parent in a fresh snapshot with its ID pinned too:
        // Toolhelp and GetProcessTimes are separate observations.
        let table = crate::sample::processes()?;
        let mut candidates = std::collections::BTreeMap::new();
        for (root, _) in held.values() {
            for p in tree(&table, root, &spare).into_iter().skip(1) {
                if !held.contains_key(&p.pid)
                    && let Some(handle) = matching_handle(&p, 0)
                {
                    candidates.insert(p.pid, (p, handle));
                }
            }
        }
        if !candidates.is_empty() {
            let verified: Vec<_> = crate::sample::processes()?
                .into_iter()
                .filter(|p| candidates.get(&p.pid).is_some_and(|(q, _)| q == p))
                .collect();
            let parents: Vec<_> = held.values().map(|(p, _)| p.clone()).collect();
            for parent in parents {
                for p in tree(&verified, &parent, &spare) {
                    if let Some(pair) = candidates.remove(&p.pid) {
                        held.insert(p.pid, pair);
                    }
                }
            }
        }
        let live: Vec<_> = held
            .values()
            .filter(|(_, h)| running(h))
            .map(|(p, _)| p)
            .collect();
        if live.is_empty() {
            break;
        }
        for p in live {
            signal_stray(p, 1);
        }
        if start.elapsed() >= grace {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let left = held
        .into_iter()
        .filter_map(|(pid, (_, h))| running(&h).then_some(pid))
        .collect();
    Ok((found, left))
}

pub fn of_channel(_: &ChannelPaths, _: i32) -> bool {
    false
}
pub fn exe_path(pid: i32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let process = open_process(pid, 0)?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: len is the writable buffer capacity in wide characters.
    let ok = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buf.as_mut_ptr(), &mut len)
    };
    (ok != 0).then(|| std::ffi::OsString::from_wide(&buf[..len as usize]).into())
}
pub fn terminate_leftovers(
    token: &str,
    session: Option<i32>,
    coalition: Option<u64>,
    start: u64,
    boot: &str,
) -> io::Result<Vec<i32>> {
    signal_leftovers(
        token,
        session,
        coalition,
        start,
        boot,
        chasm_core::os::Signal::Terminate.raw(),
    )
}
pub fn signal_leftovers(
    token: &str,
    _: Option<i32>,
    _: Option<u64>,
    _: u64,
    _: &str,
    sig: i32,
) -> io::Result<Vec<i32>> {
    let Some(job) = Job::open(token)? else {
        return Ok(Vec::new());
    };
    let pids = job.members()?;
    if sig != 0 && !pids.is_empty() {
        job.terminate()?;
    }
    Ok(pids)
}
pub fn run_members(info: &ChildInfo) -> io::Result<Vec<i32>> {
    Job::open(&info.run_token)?.map_or_else(|| Ok(Vec::new()), |job| job.members())
}
pub fn signal_group(info: &ChildInfo) -> bool {
    signal_group_with(info, chasm_core::os::Signal::Terminate.raw())
}
pub fn signal_group_with(info: &ChildInfo, sig: i32) -> bool {
    if info.run_token.is_empty() || info.pid <= 1 || info.start_us == 0 || info.pid != info.pgid {
        return false;
    }
    let Ok(Some(job)) = Job::open(&info.run_token) else {
        return false;
    };
    job.members()
        .is_ok_and(|members| members.contains(&info.pid))
        && crate::sample::start_us(info.pid) == Some(info.start_us)
        && (sig == 0 || job.terminate().is_ok())
}
pub fn channel_processes(_: &ChannelPaths, _: u64) -> io::Result<Vec<Proc>> {
    unsupported()
}
pub fn end_channel(_: &ChannelPaths, _: u64, _: Duration) -> io::Result<()> {
    unsupported()
}
#[test]
fn stops_only_matching_children() {
    let mut cmd = std::process::Command::new("cmd.exe");
    cmd.args(["/d", "/c", "ping -n 30 127.0.0.1"])
        .stdout(std::process::Stdio::null());
    let (_job, mut child) = Job::spawn(&mut cmd).unwrap();
    let pid = child.id() as i32;
    assert!(exe_path(pid).unwrap().ends_with("cmd.exe"));
    let start_us = crate::sample::start_us(pid).unwrap();
    let stop = Stop {
        pid,
        start_us,
        ask: 1,
    };
    assert!(
        descendants(std::process::id() as i32)
            .unwrap()
            .iter()
            .any(|p| p.pid == pid)
    );
    assert!(
        stop_trees(
            &[Stop {
                start_us: start_us + 1,
                ..stop
            }],
            |_| false,
            STOP_GRACE
        )
        .unwrap()
        .0
        .is_empty()
    );
    assert!(
        stop_trees(&[stop], |_| true, STOP_GRACE)
            .unwrap()
            .0
            .is_empty()
    );
    assert_eq!(
        stop_trees(&[stop], |_| false, STOP_GRACE).unwrap(),
        (vec![pid], vec![])
    );
    assert!(!child.wait().unwrap().success());
}
