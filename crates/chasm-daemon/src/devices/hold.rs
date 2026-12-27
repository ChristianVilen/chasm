//! Who may do what to a device while somebody holds it.
//!
//! Whoever has control of a device holds it, as its shim says. Everything
//! that changes a device asks [`Core::permit`] first: closing and deleting
//! it, installing, resetting and launching apps, opening URLs and input. The rule
//! is the same for all of them:
//!
//! | Held by | The user | An agent |
//! | --- | --- | --- |
//! | nobody, or the agent itself | may | may |
//! | the user | may | may not |
//! | another agent that is at it | may | may not |
//! | another agent that did nothing for [`IDLE`] | may | may, and that one loses control |
//! | nobody knows yet | may | may not, once it has waited to know |
//!
//! Looking at a device, and opening it, take nothing from anyone. Bases are
//! only the user's to delete.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chasm_device_protocol::Actor;
use chasm_protocol::DeviceProblem;

use super::core::{Core, problem};
use super::runs::Run;

/// How long an agent that has control may do nothing before another agent
/// of the worktree gets it by acting.
const IDLE: Duration = Duration::from_secs(120);

/// Who has control of a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Holder {
    Nobody,
    User,
    /// By its session.
    Agent(String),
    /// Its shim knows, and isn't connected yet.
    Unknown,
}

impl From<Option<&Actor>> for Holder {
    fn from(control: Option<&Actor>) -> Self {
        match control {
            None => Holder::Nobody,
            Some(Actor::User) => Holder::User,
            Some(Actor::Agent { session, .. }) => Holder::Agent(session.clone()),
        }
    }
}

/// What an agent does while the user has control.
pub(super) const THEIRS: &str = "Leave the device alone for now. If you need it, run \
     `chasm device ask \"<why>\"` and end your turn: the user's answer comes as a prompt";

/// When an agent last did something on a device.
pub(super) struct Work(Mutex<Working>);

struct Working {
    /// How many things are being done.
    going: usize,
    last: Instant,
}

impl Default for Work {
    /// An agent that had control under an earlier chasmd counts as having
    /// acted just now: when it did isn't known.
    fn default() -> Self {
        Self(Mutex::new(Working {
            going: 0,
            last: Instant::now(),
        }))
    }
}

impl Work {
    fn now(&self) -> MutexGuard<'_, Working> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_idle(&self) -> bool {
        let work = self.now();
        work.going == 0 && work.last.elapsed() >= IDLE
    }

    #[cfg(test)]
    pub fn pretend(&self, ago: Duration) {
        self.now().last = Instant::now().checked_sub(ago).unwrap();
    }
}

/// An agent is doing something on the device of a run, until this is
/// dropped. Nobody else gets control for want of use meanwhile.
pub(super) struct AtWork(Arc<Run>);

impl AtWork {
    pub fn on(run: &Arc<Run>) -> Self {
        run.work.now().going += 1;
        Self(run.clone())
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        let mut work = self.0.work.now();
        work.going = work.going.saturating_sub(1);
        work.last = Instant::now();
    }
}

/// Leave to change a device, to be kept while that goes on.
pub(super) struct Permit {
    _at_work: Option<AtWork>,
}

/// Who keeps an agent from a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Barred {
    User,
    Agent(String),
    Unknown,
}

impl From<Barred> for DeviceProblem {
    fn from(barred: Barred) -> Self {
        match barred {
            Barred::User => problem(
                "the user has control of the device, so nothing was done",
                THEIRS,
            ),
            Barred::Agent(by) => problem(
                format!("agent {by} of this worktree is using the device, so nothing was done"),
                "It is free once that agent hasn't acted for two minutes. Try again then, \
                 or agree with it: `chasm agent send`",
            ),
            Barred::Unknown => problem(
                "Chasm isn't connected to the device yet and can't tell who has control of it, \
                 so nothing was done",
                "Try again in a moment",
            ),
        }
    }
}

impl Core {
    /// Lets `session`, or the user, change the worktree's device, or says
    /// who is in the way. Waits a while where that isn't known. A worktree
    /// without a running device has nothing to take from anyone.
    pub fn permit(&self, worktree: &str, session: Option<&str>) -> Result<Permit, Barred> {
        let Some(session) = session else {
            return Ok(Permit { _at_work: None });
        };
        let end = Instant::now() + self.t.known;
        loop {
            let (holder, run) = self.held_by(worktree);
            let by = match holder {
                Holder::Nobody => None,
                Holder::User => return Err(Barred::User),
                Holder::Agent(by) => Some(by).filter(|by| by != session),
                Holder::Unknown if Instant::now() >= end || self.leaving() => {
                    return Err(Barred::Unknown);
                }
                Holder::Unknown => {
                    thread::sleep(self.t.tick.min(Duration::from_millis(50)));
                    continue;
                }
            };
            if let (Some(by), Some(run)) = (by, &run) {
                if !run.work.is_idle() {
                    return Err(Barred::Agent(by));
                }
                run.release(&Actor::Agent {
                    session: by,
                    turn: None,
                });
            }
            return Ok(Permit {
                _at_work: run.as_ref().map(AtWork::on),
            });
        }
    }
}
