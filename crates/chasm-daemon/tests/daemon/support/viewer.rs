//! A viewer connection to a PTY shim, as the UI makes.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use chasm_shim_protocol::{
    Event, Features, InputEvent, Key, Mods, PROTOCOL, Request, Role, Screen, ShimKind, read_msg,
    write_msg,
};

use super::TIMEOUT;

#[derive(Default)]
struct View {
    screen: Option<Screen>,
    /// Why the connection ended.
    ended: Option<String>,
    /// A frame that isn't a full screen first, or doesn't follow the last
    /// one: it ends the connection, and no screen counts after it.
    broken: bool,
    /// Whether the last command it was asked to run was typed.
    ran: Option<bool>,
}

/// A direct viewer connection. A thread applies frames as they arrive, so
/// the shim never finds it slow.
pub struct Viewer {
    stream: UnixStream,
    view: Arc<(Mutex<View>, Condvar)>,
}

impl Viewer {
    pub fn connect(socket: &Path, channel: &str, session: &str, run: &str) -> Self {
        let mut stream = UnixStream::connect(socket).unwrap();
        let hello = Request::Hello {
            protocol: PROTOCOL,
            channel: channel.into(),
            epoch: 0,
            role: Role::Viewer,
            frames: true,
            features: Features::RUN,
            session_id: Some(session.into()),
            run_id: Some(run.into()),
        };
        write_msg(&mut stream, &hello).unwrap();
        let view = Arc::new((Mutex::new(View::default()), Condvar::new()));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        std::thread::spawn({
            let view = view.clone();
            move || {
                let why = loop {
                    let frame = match read_msg::<Event>(&mut reader) {
                        Ok(Some(Event::Frame(frame))) => frame,
                        Ok(Some(Event::HelloAck { kind, .. })) if kind != ShimKind::Pty => {
                            break format!("not a PTY shim: {kind:?}");
                        }
                        Ok(Some(Event::Refused { reason, detail, .. })) => {
                            break format!("refused: {reason:?} {detail}");
                        }
                        Ok(Some(Event::Ran { typed, .. })) => {
                            view.0.lock().unwrap().ran = Some(typed);
                            view.1.notify_all();
                            continue;
                        }
                        Ok(Some(_)) => continue,
                        Ok(None) => break "closed".to_owned(),
                        Err(e) => break e.to_string(),
                    };
                    let mut v = view.0.lock().unwrap();
                    let applied = match &mut v.screen {
                        Some(screen) => screen.apply(&frame).is_ok(),
                        None => {
                            v.screen = Screen::from_full(&frame);
                            v.screen.is_some()
                        }
                    };
                    if !applied {
                        v.broken = true;
                        v.ended = Some("a frame didn't follow the last one".to_owned());
                        view.1.notify_all();
                        return;
                    }
                    view.1.notify_all();
                };
                view.0.lock().unwrap().ended = Some(why);
                view.1.notify_all();
            }
        });
        Self { stream, view }
    }

    pub fn send(&mut self, request: &Request) {
        write_msg(&mut self.stream, request).unwrap();
    }

    /// Types `line` and Return. Return is its own key: a shell reading a
    /// bracketed paste, as bash 5 does, takes a Return inside it as text.
    pub fn type_line(&mut self, line: &str) {
        self.send(&Request::Input(InputEvent::Paste(line.to_owned())));
        self.send(&Request::Input(InputEvent::Key {
            key: Key::Enter,
            mods: Mods::default(),
            text: Some("\r".into()),
            kind: Default::default(),
            shifted_key: None,
            base_layout_key: None,
        }));
    }

    /// Asks the shim to run `command` at the shell's prompt within `wait`;
    /// whether it did.
    pub fn run(&mut self, command: &str, wait: Duration) -> bool {
        self.view.0.lock().unwrap().ran = None;
        self.send(&Request::Run {
            id: 1,
            command: command.to_owned(),
            wait_ms: wait.as_millis() as u32,
        });
        let v = self.view.0.lock().unwrap();
        let (v, _) = (self.view.1)
            .wait_timeout_while(v, wait + TIMEOUT, |v| v.ran.is_none() && v.ended.is_none())
            .unwrap();
        v.ran.expect("an answer")
    }

    /// Waits until the screen satisfies `cond`, and returns it. Panics if
    /// the connection ends first.
    pub fn wait(&self, what: &str, cond: impl Fn(&Screen) -> bool) -> Screen {
        self.wait_for(what, |s| cond(s).then(|| s.clone()))
    }

    /// Waits for a screen row starting with `prefix` and returns the rest.
    /// The row may start with a `$ ` prompt: a shell that reads a line
    /// typed before it showed its prompt, as dash does, prints the prompt
    /// and then the line's output on one row.
    pub fn wait_row(&self, prefix: &str) -> String {
        self.wait_for(&format!("{prefix:?}"), |screen| {
            (screen.text().into_iter()).find_map(|row| {
                let row = row.strip_prefix("$ ").unwrap_or(&row);
                row.strip_prefix(prefix).map(|r| r.trim_end().to_owned())
            })
        })
    }

    fn wait_for<T>(&self, what: &str, found: impl Fn(&Screen) -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        let mut v = self.view.0.lock().unwrap();
        loop {
            if let Some(found) = v.screen.as_ref().filter(|_| !v.broken).and_then(&found) {
                return found;
            }
            if let Some(why) = &v.ended {
                panic!("viewer ended before {what}: {why}");
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for {what}: {:#?}",
                v.screen.as_ref().map(Screen::text)
            );
            v = self.view.1.wait_timeout(v, left).unwrap().0;
        }
    }

    /// The screen so far. Panics if the connection ended.
    pub fn screen(&self) -> Option<Screen> {
        let v = self.view.0.lock().unwrap();
        if let Some(why) = &v.ended {
            panic!("viewer ended: {why}");
        }
        v.screen.clone()
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}
