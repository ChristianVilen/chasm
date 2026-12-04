use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;

use crate::{Project, Tools};

/// The receipt schema this crate reads.
const SCHEMA_VERSION: u64 = 1;
/// Hook output kept per run; the tail is kept because that is where the
/// error is.
const LOG_CAP: usize = 256 * 1024;
/// stdout carries only the one-line receipt.
const STDOUT_CAP: usize = 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// How long to read output already buffered in the pipes once workmux has
/// exited. A hook can leave a background process holding the pipes open, so
/// completion never waits for end of file.
const DRAIN_AFTER_EXIT: Duration = Duration::from_millis(100);

/// Arguments for `workmux add --headless --json`.
#[derive(Clone, Debug)]
pub struct CreateRequest<'a> {
    /// Local branch to check out, created if missing.
    pub branch: &'a str,
    /// Base for a new branch (`--base`); workmux's configured base otherwise.
    pub base: Option<&'a str>,
    /// Worktree handle (`--name`); derived from the branch otherwise.
    pub name: Option<&'a str>,
    /// The workmux process group, hooks included, is killed with SIGKILL
    /// after this long.
    pub timeout: Duration,
}

/// Output workmux and its hooks wrote to stderr. Under `--json` workmux
/// sends both of a hook's streams to its own stderr, so this is the hook log
/// in order, followed by workmux's error chain on failure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Log {
    pub text: String,
    /// The start was dropped to stay within the size cap.
    pub truncated: bool,
}

/// A worktree workmux created and provisioned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub handle: String,
    pub branch: String,
    pub worktree_path: PathBuf,
    /// Where an agent should start; differs from `worktree_path` when the
    /// project config lives in a subdirectory.
    pub working_directory: PathBuf,
    pub base_branch: Option<String>,
    pub post_create_hooks_run: usize,
    pub log: Log,
}

#[derive(Debug)]
pub struct CreateFailure {
    pub kind: FailureKind,
    pub log: Log,
}

#[derive(Debug)]
pub enum FailureKind {
    /// workmux could not be started.
    Spawn(io::Error),
    /// Reading its output or waiting for it failed.
    Io(io::Error),
    /// workmux exited unsuccessfully: a failing hook, an invalid branch, a
    /// workmux without `--headless`, or any other error. workmux tries to
    /// roll back a worktree whose provisioning failed, and the log says when
    /// that rollback failed too.
    Exited(ExitStatus),
    /// The timeout passed and the process group was killed. The worktree may
    /// exist half-provisioned.
    TimedOut,
    /// workmux succeeded but its stdout was not a receipt this crate reads.
    BadReceipt { stdout: String, error: String },
}

impl fmt::Display for CreateFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            FailureKind::Spawn(error) => write!(f, "could not start workmux: {error}"),
            FailureKind::Io(error) => write!(f, "workmux i/o failed: {error}"),
            FailureKind::Exited(status) => write!(f, "workmux failed ({status})"),
            FailureKind::TimedOut => write!(f, "workmux timed out"),
            FailureKind::BadReceipt { error, .. } => {
                write!(f, "workmux printed an unreadable receipt: {error}")
            }
        }
    }
}

impl std::error::Error for CreateFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            FailureKind::Spawn(error) | FailureKind::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Receipt {
    handle: String,
    branch: String,
    worktree_path: PathBuf,
    working_directory: PathBuf,
    base_branch: Option<String>,
    post_create_hooks_run: usize,
}

/// Runs `workmux add --headless --json` in the project's main worktree with
/// `tools.env` as its whole environment and stdin closed. Callers should
/// list worktrees again afterwards whatever the result: a timeout can leave
/// a worktree behind.
pub fn create_worktree(
    tools: &Tools,
    project: &Project,
    request: &CreateRequest<'_>,
) -> Result<Created, CreateFailure> {
    let mut cmd = tools.command(&tools.workmux);
    cmd.current_dir(&project.root)
        .args(["add", "--headless", "--json"]);
    if let Some(base) = request.base {
        cmd.arg("--base").arg(base);
    }
    if let Some(name) = request.name {
        cmd.arg("--name").arg(name);
    }
    cmd.arg("--")
        .arg(request.branch)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let child = cmd.spawn().map_err(|error| CreateFailure {
        kind: FailureKind::Spawn(error),
        log: Log::default(),
    })?;
    let mut run = Run::new(child);
    let status = run.wait(request.timeout);
    let log = run.log();
    let fail = |kind, log| Err(CreateFailure { kind, log });
    let status = match status {
        Ok(Some(status)) => status,
        Ok(None) => return fail(FailureKind::TimedOut, log),
        Err(error) => return fail(FailureKind::Io(error), log),
    };
    if !status.success() {
        return fail(FailureKind::Exited(status), log);
    }
    match parse_receipt(&run.stdout, run.stdout_truncated) {
        Ok(receipt) => Ok(Created {
            handle: receipt.handle,
            branch: receipt.branch,
            worktree_path: canonical(receipt.worktree_path),
            working_directory: canonical(receipt.working_directory),
            base_branch: receipt.base_branch,
            post_create_hooks_run: receipt.post_create_hooks_run,
            log,
        }),
        Err(error) => fail(
            FailureKind::BadReceipt {
                stdout: String::from_utf8_lossy(&run.stdout).into_owned(),
                error,
            },
            log,
        ),
    }
}

/// Canonical like the paths `list_worktrees` returns, so they compare equal.
fn canonical(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

fn parse_receipt(stdout: &[u8], truncated: bool) -> Result<Receipt, String> {
    if truncated {
        return Err(format!("stdout exceeds {STDOUT_CAP} bytes"));
    }
    let line = stdout
        .split(|&byte| byte == b'\n')
        .rfind(|line| !line.trim_ascii().is_empty())
        .ok_or("stdout is empty")?;
    let value: serde_json::Value =
        serde_json::from_slice(line).map_err(|error| error.to_string())?;
    match value
        .get("schema_version")
        .and_then(|version| version.as_u64())
    {
        Some(SCHEMA_VERSION) => {}
        Some(version) => return Err(format!("unsupported schema_version {version}")),
        None => return Err("missing schema_version".to_string()),
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

/// A running workmux and its captured output. Output is read on the calling
/// thread with poll, so a hook that keeps a pipe open cannot block it. If
/// dropped before workmux is reaped, its process group is killed.
struct Run {
    child: Child,
    reaped: bool,
    /// stdout and stderr; `None` once at end of file.
    pipes: [Option<OwnedFd>; 2],
    stdout: Vec<u8>,
    stdout_truncated: bool,
    stderr: Vec<u8>,
    stderr_truncated: bool,
}

impl Run {
    fn new(mut child: Child) -> Self {
        let stdout = child.stdout.take().map(OwnedFd::from);
        let stderr = child.stderr.take().map(OwnedFd::from);
        Self {
            child,
            reaped: false,
            pipes: [stdout, stderr],
            stdout: Vec::new(),
            stdout_truncated: false,
            stderr: Vec::new(),
            stderr_truncated: false,
        }
    }

    /// Waits for workmux to exit, killing its process group after
    /// `timeout`. Returns `None` on timeout.
    fn wait(&mut self, timeout: Duration) -> io::Result<Option<ExitStatus>> {
        let deadline = Instant::now().checked_add(timeout);
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                self.reaped = true;
                break Some(status);
            }
            let remaining =
                deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if remaining == Some(Duration::ZERO) {
                self.kill()?;
                break None;
            }
            self.pump(remaining.map_or(POLL_INTERVAL, |remaining| remaining.min(POLL_INTERVAL)))?;
        };
        let drain_until = Instant::now() + DRAIN_AFTER_EXIT;
        while Instant::now() < drain_until && self.pump(Duration::ZERO)? {}
        self.pipes = [None, None];
        Ok(status)
    }

    /// Kills workmux's process group and reaps workmux. Until it is reaped,
    /// workmux's pid names its group, so the signal cannot reach another.
    fn kill(&mut self) -> io::Result<()> {
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        self.child.wait()?;
        self.reaped = true;
        Ok(())
    }

    /// Waits up to `timeout` for output and reads what is ready. Returns
    /// whether anything was read.
    fn pump(&mut self, timeout: Duration) -> io::Result<bool> {
        let open: Vec<usize> = (0..2).filter(|&i| self.pipes[i].is_some()).collect();
        if open.is_empty() {
            std::thread::sleep(timeout);
            return Ok(false);
        }
        let timeout = Timespec::try_from(timeout).map_err(io::Error::other)?;
        let mut fds: Vec<PollFd<'_>> = open
            .iter()
            .map(|&i| PollFd::new(self.pipes[i].as_ref().unwrap(), PollFlags::IN))
            .collect();
        loop {
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        let ready: Vec<usize> = open
            .iter()
            .zip(&fds)
            .filter(|(_, fd)| !fd.revents().is_empty())
            .map(|(&i, _)| i)
            .collect();
        drop(fds);
        let mut any = false;
        let mut buf = [0u8; 64 * 1024];
        for i in ready {
            // poll reported the pipe readable, so one read does not block.
            let n = loop {
                match rustix::io::read(self.pipes[i].as_ref().unwrap(), &mut buf) {
                    Ok(n) => break n,
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(error) => return Err(error.into()),
                }
            };
            if n == 0 {
                self.pipes[i] = None;
                continue;
            }
            any = true;
            if i == 0 {
                let room = STDOUT_CAP.saturating_sub(self.stdout.len());
                self.stdout_truncated |= n > room;
                self.stdout.extend_from_slice(&buf[..n.min(room)]);
            } else {
                self.stderr.extend_from_slice(&buf[..n]);
                if self.stderr.len() > 2 * LOG_CAP {
                    self.trim_stderr();
                }
            }
        }
        Ok(any)
    }

    /// Keeps the last `LOG_CAP` bytes, starting at a UTF-8 character
    /// boundary.
    fn trim_stderr(&mut self) {
        if self.stderr.len() > LOG_CAP {
            let mut cut = self.stderr.len() - LOG_CAP;
            while self
                .stderr
                .get(cut)
                .is_some_and(|byte| byte & 0b1100_0000 == 0b1000_0000)
            {
                cut += 1;
            }
            self.stderr.drain(..cut);
            self.stderr_truncated = true;
        }
    }

    fn log(&mut self) -> Log {
        self.trim_stderr();
        Log {
            text: String::from_utf8_lossy(&self.stderr).into_owned(),
            truncated: self.stderr_truncated,
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.kill();
        }
    }
}
