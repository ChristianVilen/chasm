use super::{Ended, Log, MAX_LINE};
use std::io;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(unix)]
use rustix::event::{PollFd, PollFlags, Timespec, poll};
#[cfg(unix)]
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

/// stderr kept per run; the tail is kept because that is where the error
/// is.
const LOG_CAP: usize = 256 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// The first wait for a child that has closed its output to exit. A child
/// usually closes it by exiting and is reaped a moment later, so each wait
/// is twice the last, up to [`POLL_INTERVAL`]: one that runs on is asked
/// after no more often than one with its output open.
const FIRST_EXIT_POLL: Duration = Duration::from_micros(100);
/// How long a timed-out child's process group has after SIGTERM, to clean
/// up what it left half done, before it gets SIGKILL.
pub const TERM_GRACE: Duration = Duration::from_secs(2);
/// How long [`Run`] waits for the pipes' end of file once the child has
/// exited, before closing them unfinished: a grandchild may hold them for
/// as long as it runs, as may a child this process starts other than
/// through [`chasm_core::spawn`].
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
    #[cfg(unix)]
    pipes: [Option<OwnedFd>; 2],
    #[cfg(windows)]
    job: chasm_run::procs::Job,
    #[cfg(windows)]
    pipes: std::sync::mpsc::Receiver<(usize, io::Result<Vec<u8>>)>,
    stdout_cap: usize,
    pub stdout: Vec<u8>,
    pub stdout_truncated: bool,
    /// Whether stdout reached end of file, so `stdout` is all of it.
    pub stdout_eof: bool,
    /// [`Run::wait`] stops the child once stdout passes its cap.
    stop_at_cap: bool,
    /// How long the next wait for the exit is, with the output closed.
    exit_poll: Duration,
    #[cfg(test)]
    exit_polls: usize,
    /// [`Run::wait`] kills what is left of the process group once the child
    /// exits.
    kill_group_at_exit: bool,
    stderr: Vec<u8>,
    stderr_truncated: bool,
    /// When reading lines: each stream's unfinished line, and the lines
    /// read and not yet taken, from both streams in the order read.
    lines: Option<Lines>,
}

#[derive(Default)]
struct Lines {
    /// A carriage return ends a line too, as one drawn over does.
    redrawn: bool,
    partial: [Vec<u8>; 2],
    ready: Vec<String>,
}

impl Lines {
    fn push(&mut self, i: usize, mut bytes: &[u8]) {
        loop {
            let ends = |b: &u8| *b == b'\n' || self.redrawn && *b == b'\r';
            let at = bytes.iter().position(ends);
            let (line, rest) = match at {
                Some(at) => (&bytes[..at], Some(&bytes[at + 1..])),
                None => (bytes, None),
            };
            self.partial[i].extend_from_slice(line);
            self.cut(i);
            let Some(rest) = rest else {
                break;
            };
            self.finish(i);
            bytes = rest;
        }
    }

    /// Ends a line at `MAX_LINE` bytes, or a few less to keep a character
    /// whole, and goes on with the rest.
    fn cut(&mut self, i: usize) {
        while self.partial[i].len() > MAX_LINE {
            // Cut before a character's continuation bytes, not inside it.
            let line = &self.partial[i];
            let mut cut = MAX_LINE;
            while cut > MAX_LINE - 3 && line.get(cut).is_some_and(|b| b & 0xC0 == 0x80) {
                cut -= 1;
            }
            let rest = self.partial[i].split_off(cut);
            self.finish(i);
            self.partial[i] = rest;
        }
    }

    fn finish(&mut self, i: usize) {
        let mut line = std::mem::take(&mut self.partial[i]);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        self.ready.push(String::from_utf8_lossy(&line).into_owned());
    }

    fn flush(&mut self) {
        for i in 0..2 {
            if !self.partial[i].is_empty() {
                self.finish(i);
            }
        }
    }
}

/// Runs `cmd` as [`Command::output`] does, but stops its process group
/// at `deadline`, returning `None`. Keeps at most 16 MiB of stdout and the
/// tail of stderr.
pub fn output_by(cmd: &mut Command, deadline: Instant) -> io::Result<Option<Output>> {
    if Instant::now() >= deadline {
        return Ok(None);
    }
    let mut run = Run::spawn(cmd.stdin(Stdio::null()), 16 << 20)?;
    // Starting may have waited for other children to start.
    let timeout = deadline.saturating_duration_since(Instant::now());
    let Some(status) = run.wait(timeout)? else {
        return Ok(None);
    };
    Ok(Some(Output {
        status,
        stdout: std::mem::take(&mut run.stdout),
        stderr: run.log().text.into_bytes(),
    }))
}

impl Run {
    /// Starts `cmd` in a process group of its own with stdout and stderr
    /// piped, keeping at most `stdout_cap` bytes of stdout.
    pub fn spawn(cmd: &mut Command, stdout_cap: usize) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let (job, mut child) =
                chasm_run::procs::Job::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::piped()))?;
            let (tx, pipes) = std::sync::mpsc::sync_channel(8);
            for (i, mut pipe) in [
                Box::new(child.stdout.take().unwrap()) as Box<dyn io::Read + Send>,
                Box::new(child.stderr.take().unwrap()),
            ]
            .into_iter()
            .enumerate()
            {
                let tx = tx.clone();
                std::thread::Builder::new().spawn(move || {
                    loop {
                        let mut buf = vec![0; 65536];
                        let result = pipe.read(&mut buf).map(|n| {
                            buf.truncate(n);
                            buf
                        });
                        let done = !matches!(&result,Ok(b) if !b.is_empty());
                        if tx.send((i, result)).is_err() || done {
                            break;
                        }
                    }
                })?;
            }
            Ok(Self::new(child, stdout_cap, job, pipes))
        }
        #[cfg(unix)]
        {
            let child = chasm_core::spawn::spawn(
                cmd.stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .process_group(0),
            )?;
            Ok(Self::new(child, stdout_cap))
        }
    }

    fn new(
        child: Child,
        stdout_cap: usize,
        #[cfg(windows)] job: chasm_run::procs::Job,
        #[cfg(windows)] pipes: std::sync::mpsc::Receiver<(usize, io::Result<Vec<u8>>)>,
    ) -> Self {
        #[cfg(unix)]
        let (child, pipes) = {
            let mut child = child;
            let pipes = [
                child.stdout.take().map(OwnedFd::from),
                child.stderr.take().map(OwnedFd::from),
            ];
            (child, pipes)
        };
        Self {
            child,
            reaped: false,
            pipes,
            #[cfg(windows)]
            job,
            stdout_cap,
            stdout: Vec::new(),
            stdout_truncated: false,
            stop_at_cap: false,
            exit_poll: FIRST_EXIT_POLL,
            #[cfg(test)]
            exit_polls: 0,
            kill_group_at_exit: false,
            stdout_eof: false,
            stderr: Vec::new(),
            stderr_truncated: false,
            lines: None,
        }
    }

    /// The child's pid, which is also its process group's ID.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Starts `cmd` like [`Run::spawn`], to be read as lines with
    /// [`Run::wait_lines`]: both streams go to the line callback and to
    /// [`Run::log`], stdout isn't kept apart.
    pub fn spawn_lines(cmd: &mut Command) -> io::Result<Self> {
        let mut run = Self::spawn(cmd, 0)?;
        run.lines = Some(Lines::default());
        Ok(run)
    }

    /// [`Run::spawn_lines`] for a command that redraws a line, such as one
    /// showing its progress: each drawing of it is a line.
    pub fn spawn_redrawn(cmd: &mut Command) -> io::Result<Self> {
        let mut run = Self::spawn_lines(cmd)?;
        run.lines = Some(Lines {
            redrawn: true,
            ..Lines::default()
        });
        Ok(run)
    }

    /// Waits for a child started by [`Run::spawn_lines`] to exit, passing
    /// each line of its output to `on_line` as it is read, without its
    /// line ending. Stops the process group as [`Run::wait`] does once
    /// `timeout` passes or `stop` is set.
    pub fn wait_lines(
        &mut self,
        timeout: Duration,
        stop: &AtomicBool,
        on_line: &mut dyn FnMut(&str),
    ) -> io::Result<Ended> {
        let deadline = Instant::now().checked_add(timeout);
        let ended = loop {
            self.take_lines(on_line);
            if let Some(status) = self.child.try_wait()? {
                self.reaped = true;
                break Ended::Exited(status);
            }
            if stop.load(Ordering::Relaxed) {
                self.terminate()?;
                break Ended::Stopped;
            }
            let remaining =
                deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if remaining == Some(Duration::ZERO) {
                self.terminate()?;
                break Ended::TimedOut;
            }
            self.pump(remaining.map_or(POLL_INTERVAL, |remaining| remaining.min(POLL_INTERVAL)))?;
        };
        self.drain()?;
        if let Some(lines) = &mut self.lines {
            lines.flush();
        }
        self.take_lines(on_line);
        Ok(ended)
    }

    fn take_lines(&mut self, on_line: &mut dyn FnMut(&str)) {
        if let Some(lines) = &mut self.lines {
            for line in lines.ready.drain(..) {
                on_line(&line);
            }
        }
    }

    /// Makes [`Run::wait`] stop the child once stdout passes its cap,
    /// rather than read on to its end.
    pub fn stop_at_cap(&mut self) {
        self.stop_at_cap = true;
    }

    /// Makes [`Run::wait`] kill what is left of the child's process group,
    /// such as a background descendant, once the child exits and its output
    /// is read. The child is reaped only after, so its pid still names its
    /// group when the group is killed.
    pub fn kill_group_at_exit(&mut self) {
        self.kill_group_at_exit = true;
    }

    /// The child's exit status, once it has exited, reaped. See
    /// [`Run::kill_group_at_exit`].
    fn exited(&mut self) -> io::Result<Option<ExitStatus>> {
        if !self.kill_group_at_exit {
            return self.child.try_wait();
        }
        #[cfg(unix)]
        {
            let pid = Pid::from_child(&self.child);
            let exited = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
            match waitid(WaitId::Pid(pid), exited) {
                Ok(Some(_)) => {}
                Ok(None) | Err(rustix::io::Errno::INTR) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            self.drain()?;
            let _ = kill_process_group(pid, Signal::KILL);
            self.child.wait().map(Some)
        }
        #[cfg(windows)]
        {
            let Some(status) = self.child.try_wait()? else {
                return Ok(None);
            };
            self.drain()?;
            let _ = self.job.terminate();
            Ok(Some(status))
        }
    }

    /// Waits for the child to exit, stopping its process group after
    /// `timeout` (see [`Run::terminate`]), or once stdout passes its cap
    /// if [`Run::stop_at_cap`] was called. Returns `None` when stopped.
    pub fn wait(&mut self, timeout: Duration) -> io::Result<Option<ExitStatus>> {
        self.wait_until(timeout, &AtomicBool::new(false))
    }
    pub fn wait_until(
        &mut self,
        timeout: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Option<ExitStatus>> {
        let deadline = Instant::now().checked_add(timeout);
        let status = loop {
            if let Some(status) = self.exited()? {
                self.reaped = true;
                break Some(status);
            }
            if stop.load(Ordering::Acquire) || self.stop_at_cap && self.stdout_truncated {
                self.terminate()?;
                break None;
            }
            let remaining =
                deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if remaining == Some(Duration::ZERO) {
                self.terminate()?;
                break None;
            }
            self.pump(remaining.map_or(POLL_INTERVAL, |remaining| remaining.min(POLL_INTERVAL)))?;
        };
        self.drain()?;
        Ok(status)
    }

    /// Reads what the exited child left in the pipes, up to their end of
    /// file or for [`DRAIN_AFTER_EXIT`], then closes them.
    fn drain(&mut self) -> io::Result<()> {
        let drain_until = Instant::now() + DRAIN_AFTER_EXIT;
        let mut reads = 0;
        while self.open() {
            let left = drain_until.saturating_duration_since(Instant::now());
            if !self.pump(left)? {
                break;
            }
            reads += 1;
            if Instant::now() >= drain_until && reads >= DRAIN_MIN_READS {
                break;
            }
        }
        #[cfg(unix)]
        {
            self.pipes = [None, None];
        }
        Ok(())
    }

    #[cfg(unix)]
    fn open(&self) -> bool {
        self.pipes.iter().any(Option::is_some)
    }
    #[cfg(windows)]
    fn open(&self) -> bool {
        true
    }

    /// Sleeps before the exit of a child that closed its output is asked
    /// after again, at most `timeout`. See [`FIRST_EXIT_POLL`].
    fn await_exit(&mut self, timeout: Duration) {
        #[cfg(test)]
        {
            self.exit_polls += 1;
        }
        std::thread::sleep(self.exit_poll.min(timeout));
        self.exit_poll = (self.exit_poll * 2).min(POLL_INTERVAL);
    }

    #[cfg(windows)]
    fn terminate(&mut self) -> io::Result<()> {
        self.kill()
    }
    #[cfg(windows)]
    fn kill(&mut self) -> io::Result<()> {
        self.job.terminate()?;
        self.child.wait()?;
        self.reaped = true;
        Ok(())
    }
    #[cfg(windows)]
    fn pump(&mut self, timeout: Duration) -> io::Result<bool> {
        use std::sync::mpsc::RecvTimeoutError;
        match self.pipes.recv_timeout(timeout) {
            Ok((i, result)) => {
                let buf = result?;
                if buf.is_empty() {
                    self.stdout_eof |= i == 0;
                } else {
                    self.capture(i, &buf);
                }
                Ok(true)
            }
            Err(RecvTimeoutError::Disconnected) => {
                if !self.reaped {
                    self.await_exit(timeout);
                }
                Ok(false)
            }
            Err(RecvTimeoutError::Timeout) => Ok(false),
        }
    }

    /// The child's [`strays`], when reading lines: a hook may be a runner
    /// that gives each check a group of its own. What a stopped git left
    /// running, it left on purpose.
    #[cfg(unix)]
    fn strays(&self) -> Vec<chasm_run::sample::Proc> {
        match self.lines {
            Some(_) => strays(self.child.id() as i32),
            None => Vec::new(),
        }
    }

    /// Sends the child's process group, and its [`Run::strays`], SIGTERM
    /// and gives them up to [`TERM_GRACE`] to finish, reading output
    /// meanwhile: until the child has exited and none of the others is
    /// left. Then kills those that are, and reaps the child. The child
    /// stays unreaped until then, so its pid still names its group.
    #[cfg(unix)]
    fn terminate(&mut self) -> io::Result<()> {
        use chasm_run::procs::signal_stray;
        let pid = Pid::from_child(&self.child);
        // Listed while their parents live, which is how they are found.
        let mut strays = self.strays();
        let _ = kill_process_group(pid, Signal::TERM);
        for stray in &strays {
            signal_stray(stray, Signal::TERM.as_raw());
        }
        let deadline = Instant::now() + TERM_GRACE;
        let exited = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        let mut error = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match waitid(WaitId::Pid(pid), exited) {
                Ok(Some(_))
                    if group_empty(self.child.id() as i32)
                        && !strays.iter().any(|p| signal_stray(p, 0)) =>
                {
                    break;
                }
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(e) => {
                    error = Some(e.into());
                    break;
                }
            }
            if let Err(e) = self.pump(left.min(POLL_INTERVAL)) {
                error = Some(e);
                break;
            }
        }
        // With what they started since.
        strays.extend(self.strays());
        let killed = self.kill();
        for stray in &strays {
            signal_stray(stray, Signal::KILL.as_raw());
        }
        error.map_or(killed, Err)
    }

    /// Kills the child's process group and reaps the child. Until it is
    /// reaped, the child's pid names its group, so the signal cannot reach
    /// another.
    #[cfg(unix)]
    fn kill(&mut self) -> io::Result<()> {
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        self.child.wait()?;
        self.reaped = true;
        Ok(())
    }

    /// Waits up to `timeout` for output and reads what is ready. Returns
    /// whether a pipe was ready: had output or reached end of file.
    #[cfg(unix)]
    fn pump(&mut self, timeout: Duration) -> io::Result<bool> {
        let open: Vec<usize> = (0..2).filter(|&i| self.pipes[i].is_some()).collect();
        if open.is_empty() {
            self.await_exit(timeout);
            return Ok(false);
        }
        let mut fds: Vec<PollFd<'_>> = open
            .iter()
            .map(|&i| PollFd::new(self.pipes[i].as_ref().unwrap(), PollFlags::IN))
            .collect();
        let until = Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let left = Timespec::try_from(left).map_err(io::Error::other)?;
            match poll(&mut fds, Some(&left)) {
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
        let any = !ready.is_empty();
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
            self.capture(i, &buf[..n]);
        }
        Ok(any)
    }

    fn capture(&mut self, i: usize, buf: &[u8]) {
        let n = buf.len();
        if let Some(lines) = &mut self.lines {
            lines.push(i, &buf[..n]);
            self.stderr.extend_from_slice(&buf[..n]);
            if self.stderr.len() > 2 * LOG_CAP {
                self.trim_stderr();
            }
        } else if i == 0 {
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

    /// The tail of stderr, or of both streams when read as lines.
    pub fn log(&mut self) -> Log {
        self.trim_stderr();
        Log {
            text: String::from_utf8_lossy(&self.stderr).into_owned(),
            truncated: self.stderr_truncated,
        }
    }
}

/// The live descendants of `leader`, which leads a process group, outside
/// that group. Found by their parents, so ask while those live.
#[cfg(unix)]
pub fn strays(leader: i32) -> Vec<chasm_run::sample::Proc> {
    let mut strays = chasm_run::procs::descendants(leader).unwrap_or_default();
    strays.retain(|p| p.pgid != leader);
    strays
}

/// Whether no live process is left in process group `pgid`. macOS leaves
/// zombies out of a group's signals.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn group_empty(pgid: i32) -> bool {
    Pid::from_raw(pgid).is_none_or(|pgid| rustix::process::test_kill_process_group(pgid).is_err())
}

/// Whether no live process is left in process group `pgid`. Linux signals
/// a group's zombies too, so its unreaped leader would keep it from ever
/// being empty; the process table tells them apart.
#[cfg(target_os = "linux")]
pub fn group_empty(pgid: i32) -> bool {
    chasm_run::sample::processes()
        .is_ok_and(|table| !table.iter().any(|p| p.pgid == pgid && !p.zombie))
}

impl Drop for Run {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.kill();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(60);

    /// A child another thread starts while a run's child is starting
    /// doesn't hold the run's pipes, so the run's output ends with it.
    #[test]
    fn a_child_started_meanwhile_does_not_hold_the_pipes() {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("/bin/echo");
        cmd.arg("hi");
        // The run's child takes a while to exec, so the other starts
        // meanwhile.
        // SAFETY: nanosleep is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                nap(300_000_000);
                Ok(())
            })
        };
        let other = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            let mut cmd = Command::new("/usr/bin/true");
            // Holds what it inherited until it execs.
            // SAFETY: as above.
            unsafe {
                cmd.pre_exec(|| {
                    nap(1_000_000_000);
                    Ok(())
                })
            };
            chasm_core::spawn::status(&mut cmd).unwrap();
        });
        let mut run = Run::spawn(&mut cmd, 1024).unwrap();
        assert!(run.wait(WAIT).unwrap().unwrap().success());
        assert_eq!(run.stdout, b"hi\n");
        assert!(run.stdout_eof, "the other child held stdout open");
        other.join().unwrap();
    }

    /// A child that closes its output by exiting isn't waited for by the
    /// whole interval.
    #[test]
    fn an_exit_right_after_the_output_closes_is_seen_soon() {
        let soon = (0..40).filter(|_| {
            let mut run = Run::spawn(&mut Command::new("true"), 1024).unwrap();
            assert!(run.wait(WAIT).unwrap().unwrap().success());
            // Grows to the interval only after as long has been waited.
            run.exit_poll < POLL_INTERVAL
        });
        // A busy machine may keep a few from exiting.
        assert!(soon.count() > 20);
    }

    /// One that closes its output and runs on is asked after at the
    /// interval, still stopped at its timeout or when told to, and its exit
    /// status is its own.
    #[test]
    fn a_child_running_on_with_its_output_closed_is_waited_for_without_spinning() {
        let closed = |then: &str| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", &format!("echo out; exec >&- 2>&-; {then}")]);
            Run::spawn(&mut cmd, 1024).unwrap()
        };
        let mut run = closed("sleep 1; exit 3");
        let started = Instant::now();
        assert_eq!(run.wait(WAIT).unwrap().unwrap().code(), Some(3));
        assert_eq!(run.stdout, b"out\n");
        assert!(run.stdout_eof);
        // Every sleep takes at least what it asks for.
        let most = started.elapsed().as_millis() / POLL_INTERVAL.as_millis() + 10;
        let polls = run.exit_polls as u128;
        assert!((5..=most).contains(&polls), "{polls} of at most {most}");

        let mut run = closed("exec sleep 120");
        let started = Instant::now();
        assert_eq!(run.wait(Duration::from_millis(300)).unwrap(), None);
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert_eq!(run.stdout, b"out\n");

        let mut run = closed("exec sleep 120");
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::Release);
            });
            assert_eq!(run.wait_until(WAIT, &stop).unwrap(), None);
        });
    }

    /// Sleeps `nanos` nanoseconds, interrupted or not.
    fn nap(nanos: libc::c_long) {
        let t = libc::timespec {
            tv_sec: nanos / 1_000_000_000,
            tv_nsec: nanos % 1_000_000_000,
        };
        // SAFETY: `t` is valid; the remaining time isn't wanted.
        unsafe { libc::nanosleep(&t, std::ptr::null_mut()) };
    }

    #[test]
    fn a_descendant_left_at_exit_is_killed_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let descendant = dir.path().join("descendant");
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            r#"sleep 120 > /dev/null 2>&1 & echo $! > "$0"; echo done"#,
        ])
        .arg(&descendant);
        let mut run = Run::spawn(&mut cmd, 1024).unwrap();
        run.kill_group_at_exit();
        assert!(run.wait(WAIT).unwrap().unwrap().success());
        assert_eq!(run.stdout, b"done\n");
        assert!(run.stdout_eof);
        let pid = std::fs::read_to_string(&descendant).unwrap();
        let pid = Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
        wait_until("the descendant to die", || {
            rustix::process::test_kill_process(pid).is_err()
        });
    }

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

    #[test]
    fn timeout_lets_the_group_clean_up_after_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let cleaned = dir.path().join("cleaned");
        let mut cmd = Command::new("sh");
        // Cleans up on SIGTERM and then waits to be killed.
        cmd.args([
        "-c",
        r#"trap ': > "$1"; trap - TERM; while :; do sleep 1; done' TERM; : > "$0"; while :; do sleep 1; done"#,
    ])
    .args([&ready, &cleaned]);
        let mut run = Run::spawn(&mut cmd, 1024).unwrap();
        wait_until("the fixture to be ready", || ready.exists());

        let started = Instant::now();
        assert_eq!(run.wait(Duration::ZERO).unwrap(), None);
        assert!(cleaned.exists());
        // It ignored the SIGTERM after cleaning up, so it was killed once
        // the grace ran out.
        assert!(started.elapsed() >= TERM_GRACE);
    }

    #[test]
    fn timeout_gives_descendants_the_grace_after_the_child_exits() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let cleaned = dir.path().join("cleaned");
        let exited = dir.path().join("exited");
        let mut cmd = Command::new("sh");
        // The child exits on SIGTERM at once. Its hook cleans up only once
        // the child has exited: the child holds the only writer of the
        // `exited` FIFO, which the hook reads to its end. The hook is ready
        // once it has the FIFO and its trap.
        cmd.args([
        "-c",
        r#"mkfifo "$2"; exec 3<>"$2"; sh -c 'exec 4<"$2"; trap "cat <&4 >/dev/null; : > \"$1\"; exit" TERM; : > "$0"; while :; do sleep 0.05; done' "$0" "$1" "$2" 3>&- & wait"#,
    ])
    .args([&ready, &cleaned, &exited]);
        let mut run = Run::spawn(&mut cmd, 1024).unwrap();
        wait_until("the fixture to be ready", || ready.exists());

        let started = Instant::now();
        assert_eq!(run.wait(Duration::ZERO).unwrap(), None);
        assert!(cleaned.exists());
        // And no longer than the group took to finish.
        assert!(started.elapsed() < TERM_GRACE);
    }

    #[test]
    fn a_long_line_is_cut_between_characters() {
        let mut lines = Lines::default();
        let text = "é".repeat(MAX_LINE);
        lines.push(0, format!("a{text}\n").as_bytes());
        let ready = std::mem::take(&mut lines.ready);
        assert!(ready.len() > 1);
        assert!(
            ready.iter().all(|l| !l.contains('\u{FFFD}')),
            "no character is split"
        );
        assert_eq!(ready.concat(), format!("a{text}"));
    }

    #[test]
    fn lines_of_both_streams_arrive_in_order_and_a_stop_ends_the_group() {
        let mut cmd = Command::new("sh");
        cmd.args([
        "-c",
        r#"echo one; sleep 0.1; echo two >&2; sleep 0.1; printf 'three'; sleep 0.2; printf 'x%.0s' $(seq 5000); echo; exec sleep 120"#,
    ]);
        let mut run = Run::spawn_lines(&mut cmd).unwrap();
        let stop = AtomicBool::new(false);
        let mut lines = Vec::new();
        let ended = run
            .wait_lines(WAIT, &stop, &mut |line| {
                lines.push(line.to_owned());
                if lines.len() == 4 {
                    stop.store(true, Ordering::Relaxed);
                }
            })
            .unwrap();
        assert_eq!(ended, Ended::Stopped);
        assert_eq!(lines[..2], ["one", "two"]);
        // The unfinished line waits for its end; a long one is cut.
        assert_eq!(lines[2].len(), MAX_LINE);
        assert!(lines[2].starts_with("threex"));
        assert_eq!(lines[3].len(), 5005 - MAX_LINE);
        assert!(run.log().text.starts_with("one\ntwo\nthree"));
    }

    /// A hook's child in a process group of its own is stopped with it, one
    /// that ignores SIGTERM too.
    #[test]
    fn a_stop_ends_descendants_in_groups_of_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let pids = dir.path().join("pids");
        let mut cmd = Command::new("bash");
        // Job control gives each background job its own group.
        cmd.args([
            "-c",
            r#"set -m
sleep 120 & echo $! >> "$0"
bash -c 'trap "" TERM; while :; do sleep 0.1; done' & echo $! >> "$0"
sleep 0.3; echo ready; wait"#,
        ])
        .arg(&pids);
        let mut run = Run::spawn_lines(&mut cmd).unwrap();
        let stop = AtomicBool::new(false);
        let ended = run
            .wait_lines(WAIT, &stop, &mut |_| stop.store(true, Ordering::Relaxed))
            .unwrap();
        assert_eq!(ended, Ended::Stopped);
        let pids = std::fs::read_to_string(&pids).unwrap();
        assert_eq!(pids.lines().count(), 2);
        for pid in pids.lines() {
            let pid = Pid::from_raw(pid.parse().unwrap()).unwrap();
            wait_until("the descendant to die", || {
                rustix::process::test_kill_process(pid).is_err()
            });
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    #[test]
    fn capture_and_timeout() {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "echo hello"]);
        let out = output_by(&mut cmd, Instant::now() + Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hello\r\n");
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "ping -n 30 127.0.0.1"]);
        let mut run = Run::spawn(&mut cmd, 8).unwrap();
        assert!(run.wait(Duration::from_secs(1)).unwrap().is_none());
        assert!(run.stdout_eof && run.stdout_truncated);
    }
    /// Its output closed, a command that runs on keeps its exit status and
    /// is asked after at the interval.
    #[test]
    fn waits_on_once_the_output_is_closed() {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "exit 3"]);
        let mut run = Run::spawn(&mut cmd, 8).unwrap();
        let end = run.wait(Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(end.code(), Some(3));
        run.exit_poll = FIRST_EXIT_POLL;
        for _ in 0..12 {
            run.await_exit(POLL_INTERVAL);
        }
        assert_eq!(run.exit_poll, POLL_INTERVAL);
    }
    #[test]
    fn hook_lines() {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "echo hello"]);
        let mut run = Run::spawn_lines(&mut cmd).unwrap();
        let mut lines = vec![];
        let end = run
            .wait_lines(
                Duration::from_secs(10),
                &AtomicBool::new(false),
                &mut |line| lines.push(line.to_owned()),
            )
            .unwrap();
        assert!(matches!(end,Ended::Exited(s) if s.success()));
        assert_eq!(lines, ["hello"]);
    }
}
