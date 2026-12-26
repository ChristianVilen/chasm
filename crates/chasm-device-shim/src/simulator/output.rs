//! What apps print: a terminal each for their standard output and errors.
//!
//! Terminals rather than files or pipes, since a program writes to one line
//! by line, nothing of it is on the disk before secrets are taken out, and
//! an app that outlives the shim fails to print but isn't ended for it.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use chasm_device_protocol::AppOutput;
use chasm_device_protocol::journal::{LogLevel, LogLine};

use crate::secrets::{Known, Secrets};

/// What a line may have. The rest of a longer one is left out.
const MAX_LINE: usize = 64 << 10;

/// A terminal that apps print to.
struct Terminal {
    ours: File,
    /// Held so that it stays when no app has it open.
    _theirs: OwnedFd,
    path: String,
    lines: Lines,
}

impl Terminal {
    fn open(name: &'static str) -> io::Result<Self> {
        let (mut ours, mut theirs) = (-1, -1);
        let none = std::ptr::null_mut();
        // SAFETY: the out-pointers are valid, and the others may be null.
        if unsafe { libc::openpty(&mut ours, &mut theirs, none, none.cast(), none.cast()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openpty returned two open descriptors that are this one's.
        let (ours, theirs) = unsafe { (File::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)) };
        set(ours.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC)?;
        set(theirs.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC)?;
        // SAFETY: reads the flags of an open descriptor.
        let flags = unsafe { libc::fcntl(ours.as_raw_fd(), libc::F_GETFL) };
        set(ours.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)?;
        Ok(Self {
            ours,
            path: as_printed(&theirs)?,
            _theirs: theirs,
            lines: Lines::new(name),
        })
    }

    /// Hands over the whole lines that were printed since.
    fn read(&mut self, known: &Known, found: &mut impl FnMut(LogLine)) -> io::Result<()> {
        let mut some = [0; 8 << 10];
        // One that prints without end doesn't keep the other waiting.
        for _ in 0..32 {
            match self.ours.read(&mut some) {
                Ok(0) => break,
                Ok(n) => self.lines.add(&some[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.lines.take(known, found);
        Ok(())
    }
}

fn set(fd: i32, what: i32, to: i32) -> io::Result<()> {
    // SAFETY: sets a flag of an open descriptor.
    match unsafe { libc::fcntl(fd, what, to) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Has a terminal pass on what is printed as it is, and returns its path.
fn as_printed(terminal: &OwnedFd) -> io::Result<String> {
    let fd = terminal.as_raw_fd();
    // SAFETY: an all-zero termios is valid, and is filled in before use.
    let mut mode: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is an open terminal and `mode` is valid to write to.
    if unsafe { libc::tcgetattr(fd, &mut mode) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above, and `mode` was read from the terminal.
    unsafe { libc::cfmakeraw(&mut mode) };
    // SAFETY: as above.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &mode) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut path = vec![0_u8; 256];
    // SAFETY: writes at most the given length into `path`.
    match unsafe { libc::ttyname_r(fd, path.as_mut_ptr().cast(), path.len()) } {
        0 => {}
        e => return Err(io::Error::from_raw_os_error(e)),
    }
    path.truncate(path.iter().position(|b| *b == 0).unwrap_or(path.len()));
    String::from_utf8(path).map_err(io::Error::other)
}

/// Lines out of what comes in pieces.
struct Lines {
    name: &'static str,
    waiting: Vec<u8>,
    /// The line that goes on was too long and was told.
    skipping: bool,
}

impl Lines {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            waiting: Vec::new(),
            skipping: false,
        }
    }

    fn add(&mut self, mut some: &[u8]) {
        if self.skipping {
            let Some(end) = some.iter().position(|b| *b == b'\n') else {
                return;
            };
            some = &some[end + 1..];
            self.skipping = false;
        }
        self.waiting.extend_from_slice(some);
    }

    fn take(&mut self, known: &Known, found: &mut impl FnMut(LogLine)) {
        let end = match self.waiting.iter().rposition(|b| *b == b'\n') {
            Some(end) => end + 1,
            None if self.waiting.len() > MAX_LINE => {
                self.skipping = true;
                self.waiting.len()
            }
            None => return,
        };
        let rest = self.waiting.split_off(end);
        let whole = std::mem::replace(&mut self.waiting, rest);
        // Before it is cut into lines, as a secret may have several.
        let mut text = String::from_utf8_lossy(&whole).into_owned();
        known.hide(&mut text);
        for line in text
            .lines()
            .filter(|l| !l.trim().is_empty() && !is_logged(l))
        {
            found(LogLine {
                level: LogLevel::Info,
                process: self.name.into(),
                message: line.to_owned(),
                ..LogLine::default()
            });
        }
    }
}

/// Whether the log has it too, as what `NSLog` prints, or it is a runtime's
/// about the system's own libraries.
fn is_logged(line: &str) -> bool {
    // `2027-01-31 12:00:00.123 App[4242:1234] text`
    const TIME: &[u8] = b"0000-00-00 00:00:00.000";
    let is_time = line.len() > TIME.len()
        && (line.bytes().zip(TIME)).all(|(b, t)| match t {
            b'0' => b.is_ascii_digit(),
            t => b == *t,
        });
    (is_time && line.contains("] ")) || line.starts_with("objc[")
}

/// The terminals of a device.
pub struct Output([Terminal; 2]);

impl Output {
    pub fn open() -> io::Result<Self> {
        Ok(Self([Terminal::open("stdout")?, Terminal::open("stderr")?]))
    }

    pub fn paths(&self) -> AppOutput {
        let [stdout, stderr] = &self.0;
        AppOutput {
            stdout: stdout.path.clone(),
            stderr: stderr.path.clone(),
        }
    }

    /// Waits up to `limit_ms` for something printed, and hands it over
    /// without the `secrets` there are by then.
    pub fn read(
        &mut self,
        limit_ms: i32,
        secrets: &Secrets,
        mut found: impl FnMut(LogLine),
    ) -> io::Result<()> {
        let mut fds = self.0.each_ref().map(|t| libc::pollfd {
            fd: t.ours.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        // SAFETY: `fds` are open descriptors and as many as is said.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, limit_ms) } <= 0 {
            return Ok(());
        }
        let known = secrets.known();
        (self.0.iter_mut()).try_for_each(|terminal| terminal.read(&known, &mut found))
    }
}

/// Passes on what apps print, for as long as the shim serves the device.
#[cfg(target_os = "macos")]
pub fn run(device: &std::sync::Arc<super::device::Inner>) {
    /// Between looks for the end.
    const LOOK_MS: i32 = 1000;

    let host = device.host.get().expect("set before this");
    let mut output = match Output::open() {
        Ok(output) => output,
        Err(e) => return log!("no terminal for apps to print to: {e}"),
    };
    host.output(output.paths());
    while !device.halt.is_set() {
        if let Err(e) = output.read(LOOK_MS, host.secrets(), |line| host.log(line)) {
            return log!("what apps print can't be read: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write as _;

    use super::*;
    use crate::secrets::Certainty;

    fn told(output: &mut Output, secrets: &Secrets) -> Vec<String> {
        let mut lines = Vec::new();
        let add = |l: LogLine| lines.push(format!("{}: {}", l.process, l.message));
        output.read(5000, secrets, add).unwrap();
        lines
    }

    #[test]
    fn what_an_app_prints_is_told_by_the_line_without_secrets() {
        let mut output = Output::open().unwrap();
        let secrets = Secrets::default();
        secrets.learn("hunter2\nhorse", Certainty::Sure);
        let paths = output.paths();
        let open = |path: &str| OpenOptions::new().write(true).open(path).unwrap();
        let mut stdout = open(&paths.stdout);
        stdout
            .write_all(b"loaded 3\r\n\nkey hunter2\nhorse.\nand th")
            .unwrap();
        let lines = told(&mut output, &secrets);
        assert_eq!(lines[0], "stdout: loaded 3");
        assert!(lines[1].starts_with("stdout: key ") && lines.len() == 2);
        assert!(!lines.concat().contains("hunter2") && !lines.concat().contains("horse"));
        stdout.write_all(b"en\n").unwrap();
        assert_eq!(told(&mut output, &secrets), ["stdout: and then"]);
        // Another app after the first has let go of it.
        drop(stdout);
        open(&paths.stderr)
            .write_all(
                b"2027-01-31 12:00:00.123 App[42:1] logged too\nobjc[42]: twice\n2027 is late\n",
            )
            .unwrap();
        assert_eq!(told(&mut output, &secrets), ["stderr: 2027 is late"]);
    }

    #[test]
    fn a_line_without_end_is_cut() {
        let secrets = Secrets::default();
        let known = secrets.known();
        let mut lines = Lines::new("stdout");
        let mut found = Vec::new();
        let mut add = |l: LogLine| found.push(l.message);
        lines.add(&vec![b'x'; MAX_LINE + 1]);
        lines.take(&known, &mut add);
        lines.add(b"still the same");
        lines.add(b" line\nnext\n");
        lines.take(&known, &mut add);
        assert_eq!((found.len(), found[1].as_str()), (2, "next"));
    }
}
