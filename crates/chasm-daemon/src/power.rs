//! Keeping the machine awake while agents work (`power.keep_awake`).
//!
//! While any session's turn runs and waits on no request, chasmd keeps the
//! machine from sleeping, by running `caffeinate -i -s -w <chasmd's pid>` on
//! macOS. `-i` prevents idle sleep. `-s` prevents system sleep, which also
//! covers a Mac that woke briefly by itself, and has an effect only on AC
//! power. Neither keeps the display on or is meant to hold a closed lid
//! awake. caffeinate holds both assertions for as long as it runs, and `-w`
//! ends them when chasmd exits, however it exits. On Linux, `systemd-inhibit
//! --what=idle` holds an idle inhibitor while `tail --pid=<chasmd's pid>`
//! waits for chasmd to exit. The holder runs in a process group of its own,
//! which chasmd kills as a whole once no turn runs, so no `tail` outlives its
//! inhibitor. chasmd starts it again if it exits on its own while a turn
//! runs, at most once a [`RETRY`].
//!
//! The global actor, which counts the sessions that work, says whether it
//! is wanted after each message it handles ([`wanted`]), and looks again
//! every [`CHECK`] while it is.

#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::Child;
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chasm_config::KeepAwake;

/// How long after a failed start, or an assertion that ended on its own,
/// it is started again.
const RETRY: Duration = Duration::from_secs(60);

/// How often a wanted assertion is looked at, to notice a holder that
/// exited on its own.
pub const CHECK: Duration = Duration::from_secs(10);

/// Whether the machine is kept awake with `setting`, `working` telling
/// whether a session works.
pub fn wanted(setting: KeepAwake, working: bool) -> bool {
    setting == KeepAwake::WhileWorking && working
}

/// The assertion, while it is held.
#[derive(Default)]
pub struct Assertion(Mutex<State>);

#[derive(Default)]
struct State {
    child: Option<Child>,
    /// When it was last started, to retry no sooner than [`RETRY`].
    started: Option<Instant>,
}

impl Assertion {
    /// Holds the assertion if `want`, else releases it.
    pub fn set(&self, want: bool) {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(child) = &mut st.child {
            match child.try_wait() {
                Ok(None) => {}
                // Reaped: its ID may belong to someone else now.
                Ok(Some(_)) => {
                    st.child = None;
                    eprintln!(
                        "chasmd: the keep-awake assertion ended; the machine may sleep while agents work"
                    );
                }
                Err(_) => {
                    eprintln!(
                        "chasmd: the keep-awake assertion ended; the machine may sleep while agents work"
                    );
                    // Not reaped, so its group is still its own.
                    end(st.child.take().expect("checked"));
                }
            }
        }
        match (want, st.child.is_some()) {
            (true, false) if st.started.is_none_or(|at| at.elapsed() >= RETRY) => {
                st.started = Some(Instant::now());
                match hold() {
                    Ok(child) => st.child = Some(child),
                    Err(e) => eprintln!("chasmd: cannot keep the machine awake: {e}"),
                }
            }
            (false, true) => {
                if let Some(child) = st.child.take() {
                    end(child);
                }
                st.started = None;
            }
            _ => {}
        }
    }

    /// Whether it is held.
    pub fn held(&self) -> bool {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match st.child.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => true,
            // Reaped: forget it without signalling a possibly reused ID.
            Some(Ok(Some(_))) => {
                st.child = None;
                false
            }
            _ => false,
        }
    }
}

impl Drop for Assertion {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Kills the holder `child`'s process group and reaps it.
fn end(mut child: Child) {
    // SAFETY: the group is the holder's own. Its ID is no one else's while
    // the holder isn't reaped, nor after it while anything is left in the
    // group; with nothing left, the signal finds no one, unless the ID was
    // given out again in the moment since.
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        unsafe { libc::killpg(pid, libc::SIGKILL) };
    }
    let _ = child.wait();
}

/// Starts the process that holds the assertion until its group is killed
/// or chasmd exits.
#[cfg(windows)]
fn hold() -> std::io::Result<Child> {
    Err(std::io::ErrorKind::Unsupported.into())
}
#[cfg(unix)]
fn hold() -> std::io::Result<Child> {
    let mut command = holder(&std::process::id().to_string());
    chasm_core::spawn::spawn(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0),
    )
}

#[cfg(target_os = "macos")]
fn holder(chasmd: &str) -> Command {
    let mut command = Command::new("/usr/bin/caffeinate");
    command.args(["-i", "-s", "-w", chasmd]);
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
fn holder(chasmd: &str) -> Command {
    let mut command = Command::new("systemd-inhibit");
    command.args([
        "--what=idle",
        "--who=chasmd",
        "--why=agents are working",
        "--mode=block",
        "tail",
        &format!("--pid={chasmd}"),
        "-f",
        "/dev/null",
    ]);
    command
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Held, its holder runs; released, it is gone.
    #[test]
    fn the_assertion_is_held_until_released() {
        let assertion = Assertion::default();
        assertion.set(true);
        assert!(assertion.held());
        let pid = assertion.0.lock().unwrap().child.as_ref().unwrap().id();
        assertion.set(true);
        let same = assertion.0.lock().unwrap().child.as_ref().unwrap().id();
        assert_eq!(pid, same, "held once");
        assertion.set(false);
        assert!(!assertion.held());
        // Its whole group, such as Linux's `tail`, is gone with it.
        // A killed child its parent left is reaped by whoever adopts it.
        let group = libc::pid_t::try_from(pid).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::killpg(group, 0) } == 0 {
            assert!(Instant::now() < deadline, "the holder's group outlived it");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Idle sleep is prevented, and on AC power system sleep too, until
    /// chasmd exits.
    #[cfg(target_os = "macos")]
    #[test]
    fn caffeinate_prevents_idle_and_system_sleep() {
        let command = holder("42");
        assert_eq!(command.get_program(), "/usr/bin/caffeinate");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["-i", "-s", "-w", "42"]);
    }

    /// A holder that exited on its own is forgotten, not signalled.
    #[test]
    fn an_exited_holder_is_forgotten() {
        let assertion = Assertion::default();
        let child = Command::new("true").spawn().unwrap();
        assertion.0.lock().unwrap().child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(5);
        while assertion.held() {
            assert!(Instant::now() < deadline, "the holder did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(assertion.0.lock().unwrap().child.is_none());
    }
}
