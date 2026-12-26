//! The guest helper: a small program that runs inside the device, reads its
//! UI tree and types text that has no keys. `src/guest/` is its source.
//!
//! # Lifetime
//!
//! The helper talks over one socket, its stdin and stdout, and ends when the
//! host's end closes, whether the host dropped it or died. So none is left
//! behind, and an old host's helper never meets a new host. A helper that
//! ends or hangs is replaced for the next request.

use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::core_simulator::SimDevice;
use super::error::{Result, SimulatorError};
use crate::geometry::Screen;
use crate::tree::{ElementRef, Focus, UiTree};
use crate::typing::KeyLayout;
use crate::wire::{RawFocus, RawTree, build_tree};

#[cfg(has_guest_helper)]
const EXECUTABLE: Option<(&[u8], &str)> = Some((
    include_bytes!(concat!(env!("OUT_DIR"), "/chasm-guest-helper")),
    env!("CHASM_HELPER_BUILD"),
));
#[cfg(not(has_guest_helper))]
const EXECUTABLE: Option<(&[u8], &str)> = None;

/// How long starting takes at most: well above the second it needs, since a
/// device that has just booted loads the frameworks for the first time.
const START_LIMIT: Duration = Duration::from_secs(20);
/// How long a request takes at most. The helper gives an unresponsive app 5 s
/// for each accessibility call.
const REPLY_LIMIT: Duration = Duration::from_secs(12);
/// A tree of the 10 000 elements the helper stops at is a few megabytes.
const MAX_REPLY: u64 = 64 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct HelperFailure {
    kind: String,
    detail: String,
}

#[derive(Debug, Deserialize)]
struct Hello {
    /// The source it was built from, as `build.rs` names it.
    build: String,
    missing: Vec<MissingName>,
}

/// Something the runtime lacks that part of the helper needs.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct MissingName {
    pub(crate) capability: String,
    pub(crate) name: String,
}

#[derive(Debug, Deserialize)]
struct Layouts {
    layouts: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Copies {
    copies: u64,
}

/// Requests to the device's helper, starting one when there is none.
#[derive(Debug)]
pub(crate) struct Helper {
    /// Where the executable is put for the device to run.
    dir: PathBuf,
    running: Option<Running>,
    /// The highest element number handed out, below which a new helper's
    /// numbers must not fall.
    highest: u32,
}

#[derive(Debug)]
struct Running {
    socket: BufReader<UnixStream>,
    missing: Vec<MissingName>,
    /// What this helper's element numbers are added to.
    first_number: u32,
}

impl Helper {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            running: None,
            highest: 0,
        }
    }

    /// The names this runtime lacks, by the part of the helper that needs
    /// them.
    pub(crate) fn missing(&mut self, device: &SimDevice) -> Result<&[MissingName]> {
        Ok(&self.started(device)?.missing)
    }

    pub(crate) fn tree(&mut self, device: &SimDevice, screen: Screen) -> Result<UiTree> {
        let raw: RawTree = self.ask(device, &json!({"op": "tree"}))?;
        // The request started the helper if none ran.
        let first_number = self.running.as_ref().map_or(0, |r| r.first_number);
        let highest = raw.nodes.iter().filter_map(|n| n.number).max();
        self.highest = self.highest.max(first_number + highest.unwrap_or(0));
        Ok(build_tree(raw, screen, first_number))
    }

    pub(crate) fn focus(&mut self, device: &SimDevice) -> Result<Focus> {
        let raw: RawFocus = self.ask(device, &json!({"op": "focus"}))?;
        Ok(raw.into())
    }

    pub(crate) fn key_layout(&mut self, device: &SimDevice) -> Result<KeyLayout> {
        let set: Layouts = self.ask(device, &json!({"op": "layouts"}))?;
        Ok(KeyLayout::from_names(&set.layouts))
    }

    pub(crate) fn copies(&mut self, device: &SimDevice) -> Result<u64> {
        let copies: Copies = self.ask(device, &json!({"op": "copies"}))?;
        Ok(copies.copies)
    }

    fn started(&mut self, device: &SimDevice) -> Result<&mut Running> {
        // After the device shut down the socket still takes a request, and the
        // answer would only be that the helper is gone.
        if let Err(error) = device.require_booted() {
            self.running = None;
            return Err(error);
        }
        if self.running.is_none() {
            self.running = Some(Running::start(device, &self.dir, self.highest)?);
        }
        Ok(self.running.as_mut().expect("just started"))
    }

    /// Sends a request that only reads, and sends it again to a new helper if
    /// the first one ends without answering.
    fn ask<T: DeserializeOwned>(&mut self, device: &SimDevice, request: &Value) -> Result<T> {
        let mut attempts = 2;
        let reply = loop {
            attempts -= 1;
            match self.started(device)?.exchange(request) {
                Ok(reply) => break reply,
                Err(error) => {
                    self.running = None;
                    // One that hangs would hang again, so only one that ended
                    // is replaced at once.
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                        return Err(SimulatorError::Unresponsive("the simulator helper"));
                    }
                    if attempts == 0 {
                        return Err(SimulatorError::HelperLost);
                    }
                }
            }
        };
        parse(reply)
    }
}

fn parse<T: DeserializeOwned>(mut reply: Value) -> Result<T> {
    if let Some(error) = reply.get_mut("error") {
        let HelperFailure { kind, detail } = serde_json::from_value(error.take())
            .map_err(|e| SimulatorError::Malformed(format!("a helper error: {e}")))?;
        return Err(match kind.as_str() {
            "no-app" | "unreadable" => SimulatorError::Unreadable(detail),
            "unavailable" => SimulatorError::Unavailable(detail),
            _ => SimulatorError::Refused(detail),
        });
    }
    serde_json::from_value(reply)
        .map_err(|e| SimulatorError::Malformed(format!("a helper reply: {e}")))
}

impl Running {
    fn start(device: &SimDevice, dir: &Path, first_number: u32) -> Result<Self> {
        let (contents, build) = EXECUTABLE.ok_or_else(|| {
            SimulatorError::Unavailable("the simulator helper, as this build has none".into())
        })?;
        let path = install(dir, contents, build).map_err(|e| {
            SimulatorError::Unavailable(format!("the helper's file in {}: {e}", dir.display()))
        })?;
        let socket_error = |e: io::Error| SimulatorError::Unavailable(format!("a socket: {e}"));
        // Unlike a pipe, a socket made by std raises no SIGPIPE on macOS when
        // the other end is gone, whatever the process does with that signal.
        let (ours, theirs) = UnixStream::pair().map_err(socket_error)?;
        ours.set_read_timeout(Some(START_LIMIT))
            .and_then(|()| ours.set_write_timeout(Some(REPLY_LIMIT)))
            .map_err(socket_error)?;
        device.spawn(&path, theirs.as_fd())?;
        // With its other holder gone, the socket closes when the helper ends.
        drop(theirs);

        let mut socket = BufReader::new(ours);
        let hello = read_line(&mut socket)
            .map_err(|_| SimulatorError::Unresponsive("the simulator helper"))?;
        let hello: Hello = parse(hello)?;
        if hello.build != build {
            return Err(SimulatorError::Malformed(format!(
                "helper {} answered, not {build}",
                hello.build
            )));
        }
        socket
            .get_ref()
            .set_read_timeout(Some(REPLY_LIMIT))
            .map_err(socket_error)?;
        Ok(Self {
            socket,
            missing: hello.missing,
            first_number,
        })
    }

    fn exchange(&mut self, request: &Value) -> io::Result<Value> {
        self.send(request)?;
        read_line(&mut self.socket)
    }

    fn send(&mut self, request: &Value) -> io::Result<()> {
        let mut line = request.to_string();
        line.push('\n');
        self.socket.get_mut().write_all(line.as_bytes())
    }

    fn set_value(&self, number: u32, text: &str) -> Result<Value> {
        let number = number
            .checked_sub(self.first_number)
            .filter(|n| *n > 0)
            .ok_or_else(|| SimulatorError::Refused("the element is from before".into()))?;
        Ok(json!({"op": "set-value", "ref": number, "value": text}))
    }
}

/// Text on its way into the device, in two steps: sending it, which takes no
/// time, and [finishing](Self::finish), which waits for the device.
pub struct Entry<'a> {
    helper: MutexGuard<'a, Helper>,
    /// Requests whose answers haven't been read.
    sent: u32,
}

impl<'a> Entry<'a> {
    pub(crate) fn new(mut helper: MutexGuard<'a, Helper>, device: &SimDevice) -> Result<Self> {
        helper.started(device)?;
        Ok(Self { helper, sent: 0 })
    }

    /// Types text into whatever has the keyboard, without checking that it
    /// arrived. Secure fields ignore it.
    pub fn type_text(&mut self, text: &str) -> Result<()> {
        self.send(&json!({"op": "type", "text": text}))
    }

    /// Replaces what a field holds, without the keyboard. A `UITextView`
    /// doesn't tell its app about it.
    pub fn set_value(&mut self, element: ElementRef, text: &str) -> Result<()> {
        let running = self.helper.running.as_ref();
        let request = running
            .ok_or(SimulatorError::HelperLost)?
            .set_value(element.number, text)?;
        self.send(&request)
    }

    fn send(&mut self, request: &Value) -> Result<()> {
        let running = self.helper.running.as_mut();
        let sent = running.map(|r| r.send(request));
        if !matches!(sent, Some(Ok(()))) {
            self.helper.running = None;
            return Err(SimulatorError::HelperLost);
        }
        self.sent += 1;
        Ok(())
    }

    /// Waits until the device has taken what was sent.
    pub fn finish(mut self) -> Result<()> {
        while self.sent > 0 {
            let running = self.helper.running.as_mut();
            let answer = running.ok_or(SimulatorError::HelperLost)?;
            let answer = read_line(&mut answer.socket).map_err(|_| SimulatorError::HelperLost)?;
            self.sent -= 1;
            parse::<Value>(answer)?;
        }
        Ok(())
    }
}

impl Drop for Entry<'_> {
    fn drop(&mut self) {
        if self.sent > 0 {
            // Its next answer would be taken for that to another request.
            self.helper.running = None;
        }
    }
}

fn read_line(socket: &mut BufReader<UnixStream>) -> io::Result<Value> {
    let mut line = Vec::new();
    socket.take(MAX_REPLY).read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    serde_json::from_slice(&line).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))
}

/// Puts the executable at a path named for its build, unless it is there. The
/// directory is the user's alone, since the device runs what is in it.
fn install(dir: &Path, contents: &[u8], build: &str) -> io::Result<PathBuf> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let path = dir.join(format!("chasm-guest-helper-{build}"));
    if fs::read(&path).is_ok_and(|found| found == contents) {
        return Ok(path);
    }
    // Renaming into place lets several processes do this at once and leaves a
    // copy that is running as it is.
    let fresh = dir.join(format!(".{build}.{}", std::process::id()));
    let _ = fs::remove_file(&fresh);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&fresh)
        .and_then(|mut file| file.write_all(contents))
        .and_then(|()| fs::rename(&fresh, &path));
    if written.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    written.map(|()| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_executable_is_installed_once_and_repaired_when_damaged() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("helper");
        let path = install(&dir, b"one", "b1").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&path)), (0o700, 0o700));
        fs::write(&path, "damaged").unwrap();
        assert_eq!(install(&dir, b"one", "b1").unwrap(), path);
        assert_eq!(fs::read(&path).unwrap(), b"one");
        install(&dir, b"two", "b2").unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "no temporary file");
    }

    #[test]
    fn a_helper_failure_becomes_a_typed_error() {
        let failure = |kind: &str| {
            let reply = json!({"error": {"kind": kind, "detail": "why"}});
            parse::<Value>(reply).unwrap_err()
        };
        let why = || "why".to_owned();
        assert_eq!(failure("no-app"), SimulatorError::Unreadable(why()));
        assert_eq!(failure("unavailable"), SimulatorError::Unavailable(why()));
        assert_eq!(failure("exception"), SimulatorError::Refused(why()));
    }
}
