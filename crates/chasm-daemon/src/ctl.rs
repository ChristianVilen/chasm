//! The control requests `chasm ctl` sends to chasmd over `chasmd.sock`, framed
//! like the shim protocol. Fields are only added, as optional fields with
//! defaults, so a `chasm` and a chasmd from different builds understand each
//! other.

use std::fmt::Write as _;
use std::io;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use chasm_core::channel::ChannelPaths;
use chasm_shim_protocol::{ShimKind, read_msg, write_msg};
use serde::{Deserialize, Serialize};

use crate::outbox;
use crate::recovery::InterruptReason;
use crate::singleton::SOCKET;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Status,
    /// Exit cleanly, leaving every shim running.
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Status(Status),
    ShuttingDown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    /// Scanning sessions and reconciling the outbox, or waiting on work
    /// recovery requires ([`Status::blockers`]); nothing is scheduled.
    Recovering,
    /// Recovery finished with nothing outstanding and the scheduler is
    /// enabled.
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub channel: String,
    pub epoch: u64,
    pub phase: Phase,
    pub scheduler_enabled: bool,
    /// chasmd's build. A run whose shim reports another is from another
    /// build.
    #[serde(default)]
    pub build_id: Option<String>,
    /// What keeps the scheduler off: recovery still running, a scan or
    /// database error, or a blocked run.
    #[serde(default)]
    pub blockers: Vec<String>,
    /// chasmd has accepted `Shutdown` and is about to exit.
    #[serde(default)]
    pub stopping: bool,
    pub runs: Vec<RunStatus>,
    pub outbox: Vec<OutboxEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStatus {
    pub session_id: String,
    pub run_id: String,
    pub state: RunState,
    /// Pids recovery sent SIGTERM to.
    #[serde(default)]
    pub signaled: Vec<i32>,
    #[serde(default)]
    pub detail: String,
    /// The shim's kind, from its `HelloAck` while attached.
    #[serde(default)]
    pub kind: Option<ShimKind>,
    /// The shim's build, from its `HelloAck` while attached.
    #[serde(default)]
    pub build_id: Option<String>,
    /// The last title, working directory and foreground process a PTY shim
    /// reported.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub fg: Option<String>,
    /// The `out.bin` offset after which the shim dropped the child's
    /// stdout because its spool broke: the spool is not the whole run.
    #[serde(default)]
    pub spool_broken_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    /// chasmd is the shim's controller.
    Attached { child_pid: i32 },
    /// chasmd can't control or read the run: its shim holds its lock but
    /// doesn't answer, or its files are unreadable. Its pending intents
    /// stay pending. `detail` says why.
    Blocked,
    /// The shim never recorded a child. The session is paused: nothing is
    /// sent to it or started for it until a user acts.
    SpawnFailed,
    /// The shim died without recording an exit.
    Interrupted { reason: InterruptReason },
    Exited {
        status: Option<i32>,
        signal: Option<i32>,
    },
    /// Pending intents target a run with no directory.
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub intent_id: String,
    pub session_id: String,
    pub run_id: String,
    pub status: outbox::Status,
    /// Pending and waiting for the shim's `WriteAck`.
    #[serde(default)]
    pub awaiting_ack: bool,
}

impl Status {
    /// `key=value` lines, one per daemon field, run and intent.
    pub fn to_lines(&self) -> String {
        let mut out = String::new();
        let phase = match self.phase {
            Phase::Recovering => "recovering",
            Phase::Ready => "ready",
        };
        let _ = writeln!(out, "pid={}", self.pid);
        let _ = writeln!(out, "channel={}", self.channel);
        let _ = writeln!(out, "epoch={}", self.epoch);
        let _ = writeln!(out, "phase={phase}");
        let _ = writeln!(out, "scheduler_enabled={}", self.scheduler_enabled);
        if let Some(build_id) = &self.build_id {
            let _ = writeln!(out, "build_id={build_id}");
        }
        if self.stopping {
            let _ = writeln!(out, "stopping=true");
        }
        for blocker in &self.blockers {
            let _ = writeln!(out, "blocker={blocker:?}");
        }
        for run in &self.runs {
            let state = match &run.state {
                RunState::Attached { child_pid } => format!("attached child_pid={child_pid}"),
                RunState::Blocked => "blocked".into(),
                RunState::SpawnFailed => "spawn_failed paused=true".into(),
                RunState::Interrupted { reason } => format!("interrupted reason={reason}"),
                RunState::Exited { status, signal } => {
                    format!("exited status={} signal={}", opt(*status), opt(*signal))
                }
                RunState::Missing => "missing".into(),
            };
            let _ = write!(
                out,
                "run session={} run={} state={state}",
                run.session_id, run.run_id
            );
            if let Some(kind) = run.kind {
                let kind = match kind {
                    ShimKind::Agent => "agent",
                    ShimKind::Pty => "pty",
                };
                let _ = write!(out, " kind={kind}");
            }
            if let Some(build_id) = &run.build_id {
                let _ = write!(out, " build_id={build_id}");
            }
            for (key, value) in [("title", &run.title), ("cwd", &run.cwd), ("fg", &run.fg)] {
                if let Some(value) = value {
                    let _ = write!(out, " {key}={value:?}");
                }
            }
            if let Some(offset) = run.spool_broken_at {
                let _ = write!(out, " spool_broken_at={offset}");
            }
            if !run.signaled.is_empty() {
                let _ = write!(out, " signaled={:?}", run.signaled);
            }
            if !run.detail.is_empty() {
                let _ = write!(out, " detail={:?}", run.detail);
            }
            out.push('\n');
        }
        for entry in &self.outbox {
            let _ = writeln!(
                out,
                "intent id={} session={} run={} status={}{}",
                entry.intent_id,
                entry.session_id,
                entry.run_id,
                entry.status,
                if entry.awaiting_ack {
                    " awaiting_ack=true"
                } else {
                    ""
                }
            );
        }
        out
    }
}

fn opt(v: Option<i32>) -> String {
    v.map_or_else(|| "-".into(), |v| v.to_string())
}

/// Sends one request to the channel's chasmd. Fails with `NotFound` or
/// `ConnectionRefused` if none is running.
pub fn request(paths: &ChannelPaths, request: &Request) -> io::Result<Response> {
    let path = paths.socket_path(SOCKET).map_err(io::Error::other)?;
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    write_msg(&mut stream, request).map_err(io::Error::other)?;
    read_msg(&mut stream)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "chasmd closed the connection"))
}
