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
pub fn descendants(_: i32) -> io::Result<Vec<Proc>> {
    unsupported()
}
pub fn signal_stray(_: &Proc, _: i32) -> bool {
    false
}
pub fn stop_trees(
    _: &[Stop],
    _: impl Fn(&Proc) -> bool,
    _: Duration,
) -> io::Result<(Vec<i32>, Vec<i32>)> {
    unsupported()
}
pub fn of_channel(_: &ChannelPaths, _: i32) -> bool {
    false
}
pub fn env_var(_: i32, _: &str) -> Option<String> {
    None
}
pub fn exe_path(_: i32) -> Option<std::path::PathBuf> {
    None
}
pub fn terminate_leftovers(
    token: &str,
    session: Option<i32>,
    start: u64,
    boot: &str,
) -> io::Result<Vec<i32>> {
    signal_leftovers(
        token,
        session,
        start,
        boot,
        chasm_core::os::Signal::Terminate.raw(),
    )
}
pub fn signal_leftovers(
    token: &str,
    _: Option<i32>,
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
