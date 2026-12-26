//! When each stage of a launch was reached, on stderr and in the data
//! directory's [`LOG`]: what the launch wait is made of.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use chasm_client::{ConnState, Event};
use chasm_protocol::{ServerMsg, TopicSnapshot};

/// One line per stage, added to by every launch: when it was, in Unix
/// milliseconds, the stage, and the time since the process started.
const LOG: &str = "launch.log";

static STARTED: OnceLock<Instant> = OnceLock::new();

/// Marks the process's start, which stages are counted from.
pub fn begin() {
    let _ = STARTED.set(Instant::now());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Stage {
    /// No chasmd listened: it was started, or is starting.
    Spawn,
    Socket,
    Welcome,
    Index,
    Workspace,
    /// The first chat's transcript, if one is open.
    Timeline,
}

impl Stage {
    fn of(event: &Event) -> Option<Self> {
        Some(match event {
            Event::DaemonStarting => Self::Spawn,
            Event::State(ConnState::Negotiating) => Self::Socket,
            Event::Welcome { .. } => Self::Welcome,
            Event::Topic {
                msg: ServerMsg::Snapshot { body, .. },
                ..
            } => match body {
                TopicSnapshot::Index { .. } => Self::Index,
                TopicSnapshot::Workspace { .. } => Self::Workspace,
                TopicSnapshot::Timeline { .. } => Self::Timeline,
                _ => return None,
            },
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Socket => "socket",
            Self::Welcome => "welcome",
            Self::Index => "index",
            Self::Workspace => "workspace",
            Self::Timeline => "timeline",
        }
    }
}

/// Notes each stage of this launch the first time its event passes. Kept
/// off the main thread, whose work would show as a later stage.
pub struct Stages {
    seen: HashSet<Stage>,
    log: Option<File>,
}

impl Stages {
    /// Adds to the log in `data_dir`, or only tells stderr if that can't be
    /// written.
    pub fn new(data_dir: &Path) -> Self {
        let log = chasm_core::daemon::ensure_data_dir(data_dir).and_then(|()| {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(data_dir.join(LOG))
        });
        let mut stages = Self {
            seen: HashSet::new(),
            log: log.ok(),
        };
        stages.write(&format!("connecting, build {}", chasm_build::BUILD_ID));
        stages
    }

    pub fn note(&mut self, event: &Event) {
        if let Some(stage) = Stage::of(event)
            && self.seen.insert(stage)
        {
            self.write(stage.name());
        }
    }

    fn write(&mut self, what: &str) {
        let since = STARTED.get_or_init(Instant::now).elapsed().as_millis();
        eprintln!("chasm-app: launch: {what} +{since} ms");
        if let Some(log) = &mut self.log {
            let at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let _ = log.write_all(format!("{at} {what} +{since} ms\n").as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{DaemonPhase, SubId};

    use super::*;
    use crate::sync::state::tests::welcome;

    #[test]
    fn each_stage_is_logged_once_in_the_order_it_came() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = |body| Event::Topic {
            handle: chasm_client::TopicHandle(1),
            msg: ServerMsg::Snapshot {
                sub: SubId(1),
                seq: 0,
                body,
            },
        };
        let mut stages = Stages::new(dir.path());
        for event in [
            Event::State(ConnState::Connecting),
            Event::DaemonStarting,
            Event::State(ConnState::Negotiating),
            welcome(DaemonPhase::Ready {}),
            snapshot(TopicSnapshot::Building {}),
            snapshot(TopicSnapshot::Index { rows: Vec::new() }),
            // A connection after the first is no launch.
            Event::State(ConnState::Negotiating),
            welcome(DaemonPhase::Ready {}),
            snapshot(TopicSnapshot::Index { rows: Vec::new() }),
            snapshot(TopicSnapshot::Timeline {
                rows: Vec::new(),
                len: 0,
                older: None,
            }),
        ] {
            stages.note(&event);
        }
        let log = std::fs::read_to_string(dir.path().join(LOG)).unwrap();
        let mut stages = Vec::new();
        for line in log.lines().skip(1) {
            let [at, stage, since, "ms"] = line.split(' ').collect::<Vec<_>>()[..] else {
                panic!("{line}");
            };
            assert!(at.parse::<u64>().unwrap() > 0, "{line}");
            assert!(since.starts_with('+'), "{line}");
            stages.push(stage);
        }
        assert_eq!(stages, ["spawn", "socket", "welcome", "index", "timeline"]);
    }
}
