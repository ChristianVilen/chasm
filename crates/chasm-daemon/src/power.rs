//! Keeping the machine awake while agents work (`power.keep_awake`).
//!
//! While any session's turn runs and waits on no request, chasmd keeps the
//! machine from sleeping when it is idle, by running `caffeinate -i -w
//! <chasmd's pid>` on macOS: an idle-sleep assertion only, so the display
//! still sleeps and closing the lid still sleeps the machine. The assertion
//! is held by caffeinate for as long as it runs, and `-w` ends it when
//! chasmd exits, however it exits. On Linux, `systemd-inhibit --what=idle`
//! holds an idle inhibitor while `tail --pid=<chasmd's pid>` waits for chasmd
//! to exit. chasmd ends it once no turn runs, and starts it again if it
//! exits on its own while one does, at most once a [`RETRY`].
//!
//! The global actor, which has every session's status, says whether it is
//! wanted after each message it handles ([`wanted`]).

use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chasm_config::KeepAwake;
use chasm_protocol::SessionStatus;

/// How long after a failed start, or an assertion that ended on its own,
/// it is started again.
const RETRY: Duration = Duration::from_secs(60);

/// Whether the machine is kept awake with `setting`, for sessions with
/// `statuses`: while one works.
pub fn wanted<'a>(
    setting: KeepAwake,
    mut statuses: impl Iterator<Item = &'a SessionStatus>,
) -> bool {
    setting == KeepAwake::WhileWorking && statuses.any(|s| *s == SessionStatus::Working {})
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
        if let Some(child) = &mut st.child
            && !matches!(child.try_wait(), Ok(None))
        {
            eprintln!(
                "chasmd: the keep-awake assertion ended; the machine may sleep while agents work"
            );
            st.child = None;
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
                if let Some(mut child) = st.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                st.started = None;
            }
            _ => {}
        }
    }

    /// Whether it is held.
    pub fn held(&self) -> bool {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        st.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
}

impl Drop for Assertion {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Starts the process that holds the assertion until it is killed or chasmd
/// exits.
fn hold() -> std::io::Result<Child> {
    let mut command = holder(&std::process::id().to_string());
    chasm_core::spawn::spawn(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
}

#[cfg(target_os = "macos")]
fn holder(chasmd: &str) -> Command {
    let mut command = Command::new("/usr/bin/caffeinate");
    command.args(["-i", "-w", chasmd]);
    command
}

#[cfg(not(target_os = "macos"))]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machine_is_kept_awake_while_a_session_works() {
        let idle = SessionStatus::Idle {};
        let working = SessionStatus::Working {};
        let blocked = SessionStatus::Blocked {};
        let on = KeepAwake::WhileWorking;
        assert!(!wanted(on, [].iter()));
        assert!(!wanted(on, [&idle, &blocked].into_iter()));
        assert!(wanted(on, [&idle, &working].into_iter()));
        assert!(!wanted(KeepAwake::Off, [&working].into_iter()));
    }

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
    }
}
