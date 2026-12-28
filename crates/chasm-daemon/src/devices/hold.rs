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
//! | another agent that did nothing for [`IDLE`], or whose process ended | may | may, and that one loses control |
//! | nobody knows yet | may | may not, once it has waited to know |
//!
//! Looking at a device, and opening it, take nothing from anyone. Bases are
//! only the user's to delete.

use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use chasm_device_protocol::Actor;
use chasm_model::RunState;
use chasm_protocol::{DeviceOutcome, DeviceProblem};

use super::core::{Core, problem};
use super::runs::Run;
use super::screen::plain;
use crate::Shared;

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

    /// How long until the agent loses control for want of use, or `None`
    /// while it does something.
    fn left(&self) -> Option<Duration> {
        let work = self.now();
        (work.going == 0).then(|| IDLE.saturating_sub(work.last.elapsed()))
    }

    /// Whether another may have the device, of an agent whose process
    /// `ended` or not. What such an agent started may still be at it.
    fn is_over(&self, ended: bool) -> bool {
        self.left().is_some_and(|left| ended || left.is_zero())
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
    Agent {
        session: String,
        title: Option<String>,
        /// How long until it loses control if it does nothing more.
        left: Option<Duration>,
    },
    Unknown,
}

/// What chasmd knows of an agent, by its session.
#[derive(Clone, Debug, Default)]
pub(super) struct Known {
    pub title: Option<String>,
    /// It has no process that could still use a device.
    pub ended: bool,
}

pub(super) type Who = Box<dyn Fn(&str) -> Known + Send + Sync>;

pub(super) fn who(shared: Weak<Shared>) -> Who {
    Box::new(move |session| {
        let Some(shared) = shared.upgrade() else {
            return Known::default();
        };
        let title = "SELECT coalesce(renamed, generated_title) FROM sessions WHERE session_id = ?1";
        let title = (shared.db())
            .query_row(title, [session], |r| r.get(0))
            .unwrap_or_default();
        let live = shared.engine().live(session);
        Known {
            title,
            ended: live.is_ok_and(|live| matches!(live.run, RunState::Ended { .. })),
        }
    })
}

impl Barred {
    pub fn outcome(&self) -> DeviceOutcome {
        match self {
            Barred::User | Barred::Agent { .. } => DeviceOutcome::NotInControl,
            Barred::Unknown => DeviceOutcome::NotDone,
        }
    }
}

impl From<Barred> for DeviceProblem {
    fn from(barred: Barred) -> Self {
        match barred {
            Barred::User => problem(
                "the user has control of the device, so nothing was done",
                THEIRS,
            ),
            Barred::Agent {
                session,
                title,
                left,
            } => {
                let title = title.map_or(String::new(), |t| format!(" ({:?})", plain(&t, 60)));
                let wait = "don't sleep for it: end your turn after `chasm agent heartbeat add \
                            \"use the device\" --in 5m`";
                let free = match left {
                    Some(left) => format!(
                        "It is free in {} s if that agent does nothing more on it: try again \
                         then. To wait longer, {wait}",
                        left.as_secs().max(1)
                    ),
                    None => format!(
                        "That agent is doing something on it right now. To wait for it, {wait}"
                    ),
                };
                problem(
                    format!(
                        "agent {session}{title} of this worktree is using the device, so nothing \
                         was done"
                    ),
                    format!("{free}. Or agree with it: `chasm agent send {session} \"<message>\"`"),
                )
            }
            Barred::Unknown => problem(
                "Chasm isn't connected to the device yet and can't tell who has control of it, \
                 so nothing was done",
                "Try again in a moment",
            ),
        }
    }
}

/// The session of an agent; the user has none.
pub(super) fn session_of(actor: &Actor) -> Option<&str> {
    match actor {
        Actor::User => None,
        Actor::Agent { session, .. } => Some(session),
    }
}

impl Run {
    /// Takes control from the agent of `session`, if it has it.
    pub(super) fn release_agent(&self, session: &str) {
        let agent = Actor::Agent {
            session: session.to_owned(),
            turn: None,
        };
        self.release(&agent);
        self.let_go(&agent);
    }
}

impl Core {
    fn who(&self, session: &str) -> Known {
        self.who
            .get()
            .map_or_else(Known::default, |who| who(session))
    }

    /// What tells an agent that `session` has the device.
    pub(super) fn barred_by(&self, session: String, run: &Run) -> Barred {
        Barred::Agent {
            title: self.who(&session).title,
            left: run.work.left(),
            session,
        }
    }

    /// Takes control from agents whose process has ended, so that nobody is
    /// told of one that can't use the device.
    pub(super) fn end_holds(&self) {
        let runs: Vec<Arc<Run>> = (self.state().live.values())
            .filter_map(|l| l.run.clone())
            .collect();
        for run in runs {
            if let Holder::Agent(session) = run.holder()
                && self.who(&session).ended
                && run.work.is_over(true)
            {
                run.release_agent(&session);
            }
        }
    }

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
                let known = self.who(&by);
                if !run.work.is_over(known.ended) {
                    return Err(Barred::Agent {
                        session: by,
                        title: known.title,
                        left: run.work.left(),
                    });
                }
                run.release_agent(&by);
            }
            return Ok(Permit {
                _at_work: run.as_ref().map(AtWork::on),
            });
        }
    }
}
