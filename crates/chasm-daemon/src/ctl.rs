//! The control requests `chasm ctl` sends to chasmd over `chasmd.sock`, framed
//! like the shim protocol. Fields are only added, as optional fields with
//! defaults, so a `chasm` and a chasmd from different builds understand each
//! other.

use std::fmt::Write as _;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use chasm_core::channel::ChannelPaths;
use chasm_model::{Item, ItemBody, LiveState, ScopeId};
use chasm_shim_protocol::{ShimKind, read_msg, write_msg};
use serde::{Deserialize, Serialize};

use crate::outbox;
use crate::recovery::InterruptReason;
pub use crate::resume::Check;
use crate::singleton::SOCKET;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Status,
    /// Exit cleanly, leaving every shim running.
    Shutdown,
    /// Start a session with one agent run in `cwd`, an absolute path.
    SessionNew {
        cwd: PathBuf,
    },
    /// Write `json`, one JSON value on one line, to the stdin of the
    /// session's current run. `nonce` makes the intent: the same request
    /// sent again is the same write.
    SendRaw {
        session_id: String,
        json: String,
        nonce: String,
    },
    /// The latest output lines of the session's current run, from
    /// `from_offset` on.
    Tail {
        session_id: String,
        #[serde(default)]
        from_offset: u64,
    },
    /// A page of the session's timeline: its items after ordinal
    /// `after_seq`, or from the first.
    Timeline {
        session_id: String,
        #[serde(default)]
        after_seq: Option<u64>,
    },
    /// The session's live state.
    Live {
        session_id: String,
    },
    /// Continue the session, whose current run has ended, in a new run
    /// resuming its provider session.
    Resume {
        session_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Status(Status),
    ShuttingDown,
    /// The session's run was started; `state` is where it got to in the
    /// time chasmd waited for it.
    SessionStarted {
        session_id: String,
        run_id: String,
        state: RunState,
    },
    /// The write is committed to the outbox and on its way.
    Sent {
        intent_id: String,
        run_id: String,
    },
    Tail(TailSnapshot),
    Timeline(TimelinePage),
    Live(#[serde(with = "json_text")] LiveState),
    /// The session continues in `run_id`.
    Resumed {
        run_id: String,
        state: RunState,
        check: Check,
    },
    /// The pre-resume check refused to continue the provider session.
    ResumeBlocked {
        check: Check,
        detail: String,
    },
    /// The request was refused or failed.
    Error(String),
}

/// Items of a session's timeline, in order. An empty page is the end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelinePage {
    /// Each item with its ordinal in the session.
    #[serde(with = "json_text")]
    pub items: Vec<(u64, Item)>,
}

/// Session state on the socket as its JSON text: it holds the agent's raw
/// JSON ([`chasm_model::RawJson`]), which only `serde_json` can decode.
mod json_text {
    use serde::de::{DeserializeOwned, Error as _};
    use serde::ser::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(value: &T, s: S) -> Result<S::Ok, S::Error> {
        serde_json::to_string(value)
            .map_err(S::Error::custom)?
            .serialize(s)
    }

    pub fn deserialize<'de, T: DeserializeOwned, D: Deserializer<'de>>(
        d: D,
    ) -> Result<T, D::Error> {
        serde_json::from_str(&String::deserialize(d)?).map_err(D::Error::custom)
    }
}

/// One item as `chasm ctl timeline` prints it: a header line, then the
/// body indented.
pub fn item_text(seq: u64, item: &Item) -> String {
    let mut out = format!("#{seq} {:?} {}", item.status, item.id.as_str());
    if !matches!(item.scope, ScopeId::Main {}) {
        let _ = write!(out, " in {:?}", item.scope);
    }
    let body = match &item.body {
        ItemBody::UserMessage { text, action } => match action {
            Some(action) => format!("user ({action}): {text}"),
            None => format!("user: {text}"),
        },
        ItemBody::AssistantText { text } => format!("assistant: {text}"),
        ItemBody::Reasoning { text } => format!("reasoning: {text}"),
        ItemBody::ToolCall {
            name,
            input,
            result,
            ..
        } => {
            let mut s = format!("tool {name} {input}");
            if let Some(result) = result {
                let _ = write!(
                    s,
                    "\n=> {}",
                    serde_json::to_string(result).unwrap_or_default()
                );
            }
            s
        }
        body => serde_json::to_string(body).unwrap_or_default(),
    };
    for line in body.lines() {
        let _ = write!(out, "\n  {line}");
    }
    out
}

/// Output lines of a run, read from its `out.bin`, with the counts of what
/// chasmd's sink received.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailSnapshot {
    pub run_id: String,
    pub lines: Vec<TailLine>,
    /// Where the next request continues: just past the last line returned.
    pub next_offset: u64,
    /// Lines no longer kept.
    #[serde(default)]
    pub dropped: u64,
    /// Lines the sink received twice or out of order; never more than 0.
    #[serde(default)]
    pub duplicates: u64,
    /// Lines the sink received after a hole in the output; never more than
    /// 0.
    #[serde(default)]
    pub gaps: u64,
    /// How the run ended, once every line up to its end is returned.
    #[serde(default)]
    pub ended: Option<RunState>,
    #[serde(default)]
    pub final_offset: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailLine {
    /// Where the line starts in the run's `out.bin`.
    pub offset: u64,
    /// The line, with its `\n`.
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    /// Scanning sessions and reconciling the outbox, or waiting on work
    /// recovery requires ([`Status::blockers`]).
    Recovering,
    /// Recovery finished with nothing outstanding.
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub channel: String,
    pub epoch: u64,
    pub phase: Phase,
    /// Recovery has finished without a scan or database error, so sessions
    /// without a blocked run take new work. A blocked run holds up only its
    /// own session ([`Status::blocked_sessions`]).
    pub scheduler_enabled: bool,
    /// chasmd's build. A run whose shim reports another is from another
    /// build.
    #[serde(default)]
    pub build_id: Option<String>,
    /// What keeps the phase from `Ready`: recovery still running, a scan or
    /// database error, or a blocked run.
    #[serde(default)]
    pub blockers: Vec<String>,
    /// Sessions that take no new work because one of their runs is blocked.
    #[serde(default)]
    pub blocked_sessions: Vec<String>,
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
    /// chasmd started the run's shim and hasn't attached to it yet.
    Starting,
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
        for session in &self.blocked_sessions {
            let _ = writeln!(out, "blocked_session={session}");
        }
        for run in &self.runs {
            let state = match &run.state {
                RunState::Starting => "starting".into(),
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

#[cfg(test)]
mod tests {
    use chasm_model::{OpenRequest, Request as ModelRequest};
    use chasm_shim_protocol::{read_msg, write_msg};

    use super::*;

    #[test]
    fn a_request_chasm_does_not_understand_crosses_the_socket() {
        let raw: chasm_model::RawJson =
            serde_json::from_str(r#"{"subtype":"x","a":[1,2.5]}"#).unwrap();
        let live = LiveState {
            open_requests: vec![OpenRequest {
                id: serde_json::from_str(r#"{"run":1,"provider":"r1"}"#).unwrap(),
                req: ModelRequest::Unsupported {
                    subtype: "x".into(),
                    raw,
                },
                opened_ms: 1,
            }],
            ..LiveState::default()
        };
        let mut buf = Vec::new();
        write_msg(&mut buf, &Response::Live(live.clone())).unwrap();
        let back: Response = read_msg(&mut buf.as_slice()).unwrap().unwrap();
        assert_eq!(back, Response::Live(live));
    }
}
