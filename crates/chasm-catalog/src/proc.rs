//! Child processes with a deadline and bounded output capture.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process_group};

use crate::Log;

/// stderr kept per run; the tail is kept because that is where the error
/// is.
const LOG_CAP: usize = 256 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// How long to read output already buffered in the pipes once the child has
/// exited. A grandchild can hold the pipes open, so completion never waits
/// for end of file.
const DRAIN_AFTER_EXIT: Duration = Duration::from_millis(100);
/// Reads made while output is ready after the child has exited, however
/// late this thread runs, so buffered output and its end of file are seen.
const DRAIN_MIN_READS: usize = 64;

/// A running child in its own process group and its captured output.
/// Output is read on the calling thread with poll, so a grandchild that
/// keeps a pipe open cannot block it. If dropped before the child is
/// reaped, its process group is killed.
pub struct Run {
    child: Child,
    reaped: bool,
    /// stdout and stderr; `None` once at end of file.
    pipes: [Option<OwnedFd>; 2],
    stdout_cap: usize,
    pub stdout: Vec<u8>,
    pub stdout_truncated: bool,
    /// Whether stdout reached end of file, so `stdout` is all of it.
    pub stdout_eof: bool,
    stderr: Vec<u8>,
    stderr_truncated: bool,
}

impl Run {
    /// Starts `cmd` in a process group of its own with stdout and stderr
    /// piped, keeping at most `stdout_cap` bytes of stdout.
    pub fn spawn(cmd: &mut Command, stdout_cap: usize) -> io::Result<Self> {
        let child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        Ok(Self::new(child, stdout_cap))
    }

    fn new(mut child: Child, stdout_cap: usize) -> Self {
        let stdout = child.stdout.take().map(OwnedFd::from);
        let stderr = child.stderr.take().map(OwnedFd::from);
        Self {
            child,
            reaped: false,
            pipes: [stdout, stderr],
            stdout_cap,
            stdout: Vec::new(),
            stdout_truncated: false,
            stdout_eof: false,
            stderr: Vec::new(),
            stderr_truncated: false,
        }
    }

    /// Waits for the child to exit, killing its process group after
    /// `timeout`. Returns `None` on timeout.
    pub fn wait(&mut self, timeout: Duration) -> io::Result<Option<ExitStatus>> {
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
        let mut reads = 0;
        while self.pump(Duration::ZERO)?
            && (Instant::now() < drain_until || reads < DRAIN_MIN_READS)
        {
            reads += 1;
        }
        self.pipes = [None, None];
        Ok(status)
    }

    /// Kills the child's process group and reaps the child. Until it is
    /// reaped, the child's pid names its group, so the signal cannot reach
    /// another.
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
                self.stdout_eof |= i == 0;
                continue;
            }
            any = true;
            if i == 0 {
                let room = self.stdout_cap.saturating_sub(self.stdout.len());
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

    /// The tail of stderr.
    pub fn log(&mut self) -> Log {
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

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(60);

    #[test]
    fn timeout_kills_the_process_group_and_keeps_output() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let descendant = dir.path().join("descendant");
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            r#"sleep 120 & echo $! > "$0"; echo 'provisioning...' >&2; : > "$1"; exec sleep 120"#,
        ])
        .args([&descendant, &ready]);
        let mut run = Run::spawn(&mut cmd, 1024).unwrap();
        // The timeout runs out only once the group has its descendant and
        // has written to stderr.
        wait_until("the fixture to be ready", || ready.exists());

        assert_eq!(run.wait(Duration::ZERO).unwrap(), None);
        assert_eq!(run.log().text, "provisioning...\n");
        let pid = std::fs::read_to_string(&descendant).unwrap();
        let pid = Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
        // Gone once init reaps it.
        wait_until("the descendant to die", || {
            rustix::process::test_kill_process(pid).is_err()
        });
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
