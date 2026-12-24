//! One run of an item's program: started in a process group of its own,
//! read line by line, told of clicks and the focus on its stdin, and ended
//! with everything it started.
//!
//! Its threads wait in the kernel, so a quiet program costs nothing. Two
//! read its output and keep only what is needed of it, the newest line and
//! the end of stderr; one writes to its stdin; one waits for it to exit,
//! ends what it left running, reaps it and tells the status bar's thread.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use chasm_catalog::proc::{group_empty, strays};
use chasm_model::status_bar::MAX_LINE;
#[cfg(unix)]
use chasm_run::procs::signal_stray;

use super::Msg;
use super::folder::start_of;

/// How long a program and what it started have after SIGTERM before they
/// are killed.
pub(super) use chasm_catalog::proc::TERM_GRACE as GRACE;

/// How often the rest of a program's group is looked at once it is ending.
#[cfg(unix)]
const GROUP_POLL: Duration = Duration::from_millis(50);
/// How long the end of the output is waited for once the program and its
/// group are gone: a process it put elsewhere may hold it open.
const DRAIN: Duration = Duration::from_millis(100);
/// The end of stderr kept.
const STDERR: usize = 4096;
/// Clicks waiting to be written.
const CLICKS: usize = 32;
/// These threads do little.
const STACK: usize = 256 * 1024;

/// A line of output.
#[derive(Debug, PartialEq)]
pub(super) enum Printed {
    Line(Vec<u8>),
    /// Longer than [`MAX_LINE`], and dropped.
    TooLong,
}

/// What a program wrote that is still of use.
#[derive(Default)]
struct Output {
    /// The newest line not taken yet, and when it came.
    line: Mutex<Option<(Printed, i64)>>,
    stderr: Mutex<Vec<u8>>,
}

pub(super) struct Program {
    pub run: u64,
    pub started: Instant,
    /// `started` in milliseconds since the epoch.
    pub since_ms: i64,
    /// It was told to end.
    pub ending: bool,
    output: Arc<Output>,
    /// `None` once ending, which closes its stdin.
    clicks: Option<SyncSender<Vec<u8>>>,
    group: Arc<Group>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Program {
    /// Starts `path` in `dir` with `env` alone. `tx` is told of its lines
    /// and its end as run `run`. The error is for the user.
    pub fn start(
        path: &Path,
        dir: &Path,
        env: &BTreeMap<String, String>,
        run: u64,
        tx: &Sender<Msg>,
    ) -> Result<Self, String> {
        let cannot = |e: String| format!("can't start: {e}");
        if let Some(problem) = unrunnable(path) {
            return Err(cannot(problem));
        }
        let mut command = Command::new(path);
        command
            .current_dir(dir)
            .env_clear()
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // chasmd blocks the signals that ask a program to end.
        chasm_core::spawn::reset_signal_mask(&mut command);
        let cancel = Cancel::new().map_err(|e| cannot(super::plain(&e)))?;
        let (group, pipes) = Group::spawn(&mut command).map_err(|e| {
            cannot(match (e.kind(), interpreter(path)) {
                (io::ErrorKind::NotFound, Some(name)) => {
                    format!("its first line names {name}, which isn't there")
                }
                _ => super::plain(&e),
            })
        })?;
        let group = Arc::new(group);
        let output = Arc::<Output>::default();
        let clicks = attend(&group, &output, pipes, cancel, run, tx).map_err(|e| {
            group.kill();
            let _ = group.reap();
            cannot(super::plain(&e))
        })?;
        Ok(Self {
            run,
            started: Instant::now(),
            since_ms: crate::now_ms(),
            ending: false,
            output,
            clicks: Some(clicks),
            group,
        })
    }

    /// The newest line since the last one taken, and when it came. The
    /// status bar's thread is told of the next line only once this one is
    /// taken.
    pub fn take_line(&self) -> Option<(Printed, i64)> {
        lock(&self.output.line).take()
    }

    /// The end of what it wrote to stderr, if anything.
    pub fn stderr(&self) -> Option<String> {
        whole_lines(&lock(&self.output.stderr))
    }

    /// Writes `line` to its stdin, without waiting for it to be read. The
    /// error is for the user.
    pub fn write(&self, line: Vec<u8>) -> Result<(), &'static str> {
        let Some(clicks) = &self.clicks else {
            return Err("it is being stopped");
        };
        clicks.try_send(line).map_err(|e| match e {
            TrySendError::Full(_) => "it doesn't read its clicks",
            TrySendError::Disconnected(_) => "it no longer takes clicks",
        })
    }

    /// Closes its stdin and asks it and all it started to end. Whoever
    /// calls this calls [`Self::kill`] after [`GRACE`].
    pub fn end(&mut self) {
        self.ending = true;
        self.clicks = None;
        self.group.end();
    }

    /// Kills it and all it started.
    pub fn kill(&self) {
        self.group.kill();
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        // Nothing once it is reaped.
        self.group.kill();
    }
}

/// Starts the threads of a program, and returns where its clicks go.
fn attend(
    group: &Arc<Group>,
    output: &Arc<Output>,
    pipes: Pipes,
    cancel: Cancel,
    run: u64,
    tx: &Sender<Msg>,
) -> io::Result<SyncSender<Vec<u8>>> {
    let start = |work: Box<dyn FnOnce() + Send>| {
        let named = thread::Builder::new().name("chasmd-item".into());
        named.stack_size(STACK).spawn(work).map(drop)
    };
    let cancel = Arc::new(cancel);
    // Each reader drops its sender at the end of its stream.
    let (reading, read) = mpsc::channel::<()>();
    let (clicks, inbox) = mpsc::sync_channel(CLICKS);

    let mut stdout = cancel.reader(pipes.stdout);
    let (out, done, told) = (output.clone(), reading.clone(), tx.clone());
    start(Box::new(move || {
        read_lines(&mut stdout, &mut |line| {
            let new = lock(&out.line).replace((line, crate::now_ms())).is_none();
            if new {
                let _ = told.send(Msg::Line { run });
            }
        });
        drop(done);
    }))?;
    let mut stderr = cancel.reader(pipes.stderr);
    let out = output.clone();
    start(Box::new(move || {
        read_all(&mut stderr, |bytes| {
            let mut kept = lock(&out.stderr);
            kept.extend_from_slice(tail(bytes));
            if kept.len() > 2 * STDERR {
                let cut = kept.len() - tail(&kept).len();
                kept.drain(..cut);
            }
        });
        drop(reading);
    }))?;
    start(Box::new(move || write_clicks(pipes.stdin, &inbox)))?;
    let (group, tx) = (group.clone(), tx.clone());
    start(Box::new(move || {
        group.wait_exit();
        group.finish();
        // Until the readers are through, or can't get to the end.
        let through = |wait| read.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected);
        if !through(DRAIN) {
            cancel.cancel();
            through(DRAIN);
        }
        let status = group.reap();
        let _ = tx.send(Msg::Ended { run, status });
    }))?;
    Ok(clicks)
}

fn write_clicks(mut stdin: ChildStdin, inbox: &Receiver<Vec<u8>>) {
    for line in inbox {
        if stdin.write_all(&line).is_err() {
            break;
        }
    }
}

/// The last [`STDERR`] bytes and the one before them, which tells whether
/// they start within a line.
fn tail(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.len().saturating_sub(STDERR + 1)..]
}

/// The text of the last [`STDERR`] bytes, from the start of a line unless
/// they are all of one.
fn whole_lines(bytes: &[u8]) -> Option<String> {
    let cut = bytes.len().saturating_sub(STDERR);
    let mut end = &bytes[cut..];
    if cut > 0
        && bytes[cut - 1] != b'\n'
        && let Some(at) = end.iter().position(|b| *b == b'\n')
        && !end[at..].trim_ascii().is_empty()
    {
        end = &end[at + 1..];
    }
    let text = String::from_utf8_lossy(end.trim_ascii()).into_owned();
    (!text.is_empty()).then_some(text)
}

fn read_all(from: &mut impl Read, mut each: impl FnMut(&[u8])) {
    let mut buf = vec![0; 64 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => each(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// Passes on each line that isn't blank, the last one even without an end,
/// keeping no more than [`MAX_LINE`] of one. A longer one is told as soon
/// as it is, as its end may never come.
fn read_lines(from: &mut impl Read, each: &mut dyn FnMut(Printed)) {
    fn finish(line: &mut Vec<u8>, each: &mut dyn FnMut(Printed)) {
        if !line.trim_ascii().is_empty() {
            each(Printed::Line(std::mem::take(line)));
        }
        line.clear();
    }
    let mut line = Vec::new();
    let mut skipping = false;
    read_all(from, |bytes| {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            let ends = part.ends_with(b"\n");
            let part = part.strip_suffix(b"\n").unwrap_or(part);
            if !skipping && line.len() + part.len() > MAX_LINE {
                line = Vec::new();
                skipping = true;
                each(Printed::TooLong);
            }
            if !skipping {
                line.extend_from_slice(part);
            }
            if ends {
                finish(&mut line, each);
                skipping = false;
            }
        }
    });
    finish(&mut line, each);
}

/// Why the file can't be run whatever the system says to it. A script
/// without a `#!` line would otherwise be run by `sh`.
fn unrunnable(path: &Path) -> Option<String> {
    if cfg!(windows) {
        return None;
    }
    // One that can be run but not read is left to the system.
    let start = start_of(path, 512).ok()?;
    if start.is_empty() {
        return Some("the file is empty".to_owned());
    }
    if !start.starts_with(b"#!") {
        // A compiled program has zero bytes in its header.
        let compiled = start.contains(&0);
        return (!compiled).then(|| {
            "its first line must name what runs it, such as #!/usr/bin/env python3".to_owned()
        });
    }
    let line = start.split(|b| *b == b'\n').next()?;
    line.ends_with(b"\r").then(|| {
        "its lines end as Windows writes them (CRLF); save it with Unix line ends (LF)".to_owned()
    })
}

/// What a script's first line names to run it.
fn interpreter(path: &Path) -> Option<String> {
    let start = start_of(path, 512).ok()?;
    let line = start.strip_prefix(b"#!")?.split(|b| *b == b'\n').next()?;
    let line = String::from_utf8_lossy(line);
    line.split_whitespace().next().map(str::to_owned)
}

struct Pipes {
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
}

impl Pipes {
    fn of(child: &mut Child) -> Self {
        Self {
            stdin: child.stdin.take().expect("piped"),
            stdout: child.stdout.take().expect("piped"),
            stderr: child.stderr.take().expect("piped"),
        }
    }
}

/// A program and what it started. It stays unreaped until all that has
/// ended, so its pid still names its group.
#[cfg(unix)]
struct Group {
    pid: i32,
    state: Mutex<State>,
}

#[cfg(unix)]
struct State {
    child: Child,
    reaped: bool,
    /// When it was asked to end.
    asked: Option<Instant>,
    /// What it started and put in groups of their own.
    strays: Vec<chasm_run::sample::Proc>,
}

#[cfg(unix)]
impl Group {
    fn spawn(command: &mut Command) -> io::Result<(Self, Pipes)> {
        use std::os::unix::process::CommandExt;
        let mut child = chasm_core::spawn::spawn(command.process_group(0))?;
        let pipes = Pipes::of(&mut child);
        let group = Self {
            pid: child.id() as i32,
            state: Mutex::new(State {
                child,
                reaped: false,
                asked: None,
                strays: Vec::new(),
            }),
        };
        Ok((group, pipes))
    }

    /// Asks all of it to end, once.
    fn end(&self) {
        let mut state = lock(&self.state);
        if state.reaped || state.asked.is_some() {
            return;
        }
        state.asked = Some(Instant::now());
        state.strays = strays(self.pid);
        self.signal(&state, libc::SIGTERM);
    }

    fn kill(&self) {
        let mut state = lock(&self.state);
        if state.reaped {
            return;
        }
        // With what they started since.
        state.strays.extend(strays(self.pid));
        self.signal(&state, libc::SIGKILL);
    }

    fn signal(&self, state: &State, signal: i32) {
        // SAFETY: no preconditions. The leader isn't reaped, so its pid
        // names no other group.
        unsafe { libc::kill(-self.pid, signal) };
        for stray in &state.strays {
            signal_stray(stray, signal);
        }
    }

    /// Waits for the program itself to exit, leaving it unreaped.
    fn wait_exit(&self) {
        loop {
            // SAFETY: a zeroed siginfo_t is valid, and is written by the
            // call.
            let done = unsafe {
                let mut info = std::mem::zeroed::<libc::siginfo_t>();
                let flags = libc::WEXITED | libc::WNOWAIT;
                libc::waitid(libc::P_PID, self.pid as libc::id_t, &mut info, flags)
            };
            if done == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return;
            }
        }
    }

    /// Ends what the exited program left running.
    fn finish(&self) {
        let left = |state: &State| {
            !group_empty(self.pid) || state.strays.iter().any(|p| signal_stray(p, 0))
        };
        if !left(&lock(&self.state)) {
            return;
        }
        self.end();
        loop {
            thread::sleep(GROUP_POLL);
            let state = lock(&self.state);
            if !left(&state) {
                return;
            }
            if state.asked.is_none_or(|asked| asked.elapsed() >= GRACE) {
                self.signal(&state, libc::SIGKILL);
                return;
            }
        }
    }

    /// Its exit status, once it has exited.
    fn reap(&self) -> io::Result<ExitStatus> {
        let mut state = lock(&self.state);
        let status = state.child.wait();
        state.reaped = true;
        status
    }
}

#[cfg(windows)]
struct Group {
    job: chasm_run::procs::Job,
    child: Mutex<Child>,
}

/// Windows has no way to ask: all of it is ended at once.
#[cfg(windows)]
impl Group {
    fn spawn(command: &mut Command) -> io::Result<(Self, Pipes)> {
        let (job, mut child) = chasm_run::procs::Job::spawn(command)?;
        let pipes = Pipes::of(&mut child);
        let child = Mutex::new(child);
        Ok((Self { job, child }, pipes))
    }

    fn end(&self) {
        self.kill();
    }

    fn kill(&self) {
        let _ = self.job.terminate();
    }

    fn wait_exit(&self) {
        // Only the thread that waits takes this lock.
        let _ = lock(&self.child).wait();
    }

    fn finish(&self) {
        self.kill();
    }

    fn reap(&self) -> io::Result<ExitStatus> {
        lock(&self.child).wait()
    }
}

/// Ends reads of a program's output that another process holds open.
#[cfg(unix)]
struct Cancel {
    /// Has a byte to read, which nobody takes, once cancelled.
    told: io::PipeReader,
    tell: io::PipeWriter,
}

#[cfg(unix)]
impl Cancel {
    fn new() -> io::Result<Self> {
        let (told, tell) = io::pipe()?;
        Ok(Self { told, tell })
    }

    fn cancel(&self) {
        let _ = (&self.tell).write_all(b"x");
    }

    fn reader(self: &Arc<Self>, pipe: impl Into<std::os::fd::OwnedFd>) -> Cancelled {
        Cancelled {
            pipe: std::fs::File::from(pipe.into()),
            cancel: self.clone(),
            reads: 64,
        }
    }
}

/// A pipe that ends once cancelled, after what it held then.
#[cfg(unix)]
struct Cancelled {
    pipe: std::fs::File,
    cancel: Arc<Cancel>,
    /// Reads left once cancelled, for one that is written on and on.
    reads: usize,
}

#[cfg(unix)]
impl Read for Cancelled {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use std::os::fd::AsRawFd;
        let ready = |fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut fds = [
            ready(self.pipe.as_raw_fd()),
            ready(self.cancel.told.as_raw_fd()),
        ];
        // SAFETY: `fds` is valid for its length, and both are open.
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if fds[1].revents != 0 {
            if fds[0].revents == 0 || self.reads == 0 {
                return Ok(0);
            }
            self.reads -= 1;
        }
        self.pipe.read(buf)
    }
}

/// Ending a job closes every pipe its processes hold.
#[cfg(windows)]
struct Cancel;

#[cfg(windows)]
impl Cancel {
    fn new() -> io::Result<Self> {
        Ok(Self)
    }
    fn cancel(&self) {}
    fn reader<T>(self: &Arc<Self>, pipe: T) -> T {
        pipe
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[u8]) -> Vec<Printed> {
        let mut lines = Vec::new();
        read_lines(&mut &text[..], &mut |line| lines.push(line));
        lines
    }

    fn line(text: &[u8]) -> Printed {
        Printed::Line(text.to_vec())
    }

    #[test]
    fn output_is_read_as_lines_without_blank_ones() {
        assert_eq!(lines(b""), []);
        assert_eq!(lines(b"a\n\n \r\nb"), [line(b"a"), line(b"b")]);
        assert_eq!(lines(b"\xff\xfe\n"), [line(b"\xff\xfe")]);
    }

    #[test]
    fn the_end_of_stderr_starts_with_a_whole_line() {
        let end = |text: &str| whole_lines(tail(text.as_bytes()));
        assert_eq!(end(" \n"), None);
        assert_eq!(end("a\nb\n").as_deref(), Some("a\nb"));
        let long = "x".repeat(STDERR);
        // Cut within a line, and right after one.
        assert_eq!(end(&format!("{long}\nlast\n")).as_deref(), Some("last"));
        let whole = format!("{}\nlast", "y".repeat(STDERR - 5));
        assert_eq!(end(&format!("{long}\n{whole}")), Some(whole));
        assert_eq!(end(&format!("{long}{long}\n")).unwrap().len(), STDERR - 1);
    }

    #[test]
    fn a_line_over_the_limit_is_dropped_and_told_once() {
        let longest = vec![b'x'; MAX_LINE];
        assert_eq!(lines(&longest), [line(&longest)]);
        let mut text = vec![b'x'; 5 * MAX_LINE];
        assert_eq!(lines(&text), [Printed::TooLong]);
        text.extend_from_slice(b"\nnext\n");
        assert_eq!(lines(&text), [Printed::TooLong, line(b"next")]);
    }
}
