//! The control requests `chasm ctl` sends to chasmd, carried in
//! [`ClientMsg::Ctl`] and answered by [`ServerMsg::CtlResult`] on a
//! [`ClientKind::Ctl`] connection. They are part of the protocol: a chasmd
//! and a `chasm` that agree on [`PROTOCOL`] agree on these types, and
//! changing them changes the version.
//!
//! [`ClientMsg::Ctl`]: crate::ClientMsg::Ctl
//! [`ServerMsg::CtlResult`]: crate::ServerMsg::CtlResult
//! [`ClientKind::Ctl`]: crate::ClientKind::Ctl
//! [`PROTOCOL`]: crate::PROTOCOL

use std::fmt::{self, Write as _};
use std::path::PathBuf;

use chasm_model::{InstanceId, Item, ItemBody, LiveState, PromptSource, ScopeId};
use chasm_shim_protocol::ShimKind;
use serde::{Deserialize, Serialize};

use crate::WorktreeRef;
use crate::layout::LayoutRev;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename = "CtlRequest")]
pub enum Request {
    RunScript(Box<crate::pane::Launch>),
    Panes {
        worktree: WorktreeRef,
    },
    CallingShell {
        token: crate::pane::Token,
        sid: u32,
    },
    /// Ask the connected app to open the target chat's browser.
    OpenBrowser(crate::OpenBrowser),
    /// Read or act on the page in the target chat's browser, through the
    /// connected app.
    Browser(crate::BrowserCall),
    /// Ask the other machines the connected app knows.
    Machines(Box<crate::MachineCall>),
    /// Look at or act on a worktree's device.
    Device(Box<crate::DeviceUse>),
    /// chasmd's state, bounded whatever the outbox holds.
    Status,
    /// Outbox rows enqueued after the position `after` (0 for the first),
    /// at most `limit` of them and never more than [`OUTBOX_PAGE`].
    Outbox {
        after: i64,
        limit: u32,
    },
    /// Exit cleanly, leaving every shim running.
    Shutdown,
    /// [`Self::Shutdown`] for the chasmd of `epoch` only; another answers
    /// with an error.
    ShutdownEpoch {
        epoch: u64,
    },
    /// Run a retention pass now.
    Prune,
    /// Stop the agents idle for `agents.idle_stop` as of `now_ms`, or of
    /// now.
    IdleStop {
        now_ms: Option<i64>,
    },
    /// Continue, as of `now_ms` or of now, the next session whose turn a
    /// rate limit failed and that `agents.auto_continue` continues.
    AutoContinue {
        now_ms: Option<i64>,
    },
    /// Look at the heartbeats as of `now_ms` or of now: fall due and admit
    /// the wakes.
    Heartbeats {
        now_ms: Option<i64>,
    },
    /// Look at the watches as of `now_ms` or of now: start the checks
    /// due, and wait for them to end.
    Watches {
        now_ms: Option<i64>,
    },
    /// The latest jobs snapshot, sampled again first if `fresh`.
    Jobs {
        #[serde(default)]
        fresh: bool,
    },
    /// Start a session of `harness` with one agent run in `cwd`, an
    /// absolute path.
    SessionNew {
        cwd: PathBuf,
        harness: chasm_model::Harness,
        /// The agent asks before it runs a tool, for a harness that
        /// otherwise runs them without asking.
        #[serde(default)]
        ask_approvals: bool,
    },
    /// Write `json`, one JSON value on one line, to the stdin of the
    /// session's current run. `nonce` makes the intent: the same request
    /// sent again is the same write.
    SendRaw {
        session_id: String,
        json: String,
        nonce: String,
    },
    /// The latest output lines of the session's run `run_id`, or its
    /// current one, from `from_offset` on.
    Tail {
        session_id: String,
        #[serde(default)]
        from_offset: u64,
        #[serde(default)]
        run_id: Option<String>,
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
    /// Register the git project containing `path` and list its worktrees.
    /// With `name`, also sets its display-name override.
    ProjectAdd {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Sets or clears (`None`) the display-name override of the registered
    /// project containing `path`.
    ProjectRename {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// The project containing `path`: as last listed if a worktree chasmd
    /// has listed holds `path`, else registered and listed as by
    /// `ProjectAdd`.
    ProjectOf {
        path: PathBuf,
    },
    /// Make a new project, as `CreateProject` does: `target` is an
    /// absolute path, or a name to make in `root`, else in the only root
    /// new projects are made in. With `init`, set git up in the folder
    /// there.
    ProjectNew {
        target: String,
        root: Option<PathBuf>,
        init: bool,
    },
    /// Read every registered project's worktrees again.
    ProjectRefresh,
    /// The profiles, and which projects and places are whose.
    Profiles,
    /// Move the project holding `path` to profile `profile`.
    ProfileMove {
        path: PathBuf,
        profile: String,
    },
    /// Choose profile `profile` for `path`, a place outside every
    /// profile's roots, or a project yet to have one.
    ProfilePlace {
        path: PathBuf,
        profile: String,
    },
    /// The rows owned by a profile not among `profiles`, the IDs a config
    /// has: what that config would leave without a profile.
    UnknownProfiles {
        profiles: Vec<String>,
    },
    /// Stop run `run_id`, the current run of agent session `session_id`,
    /// and what it left running. Asking again for the same run changes
    /// nothing.
    StopRun {
        session_id: String,
        run_id: String,
    },
    /// Where `chasm terminal create`, run in `caller`, puts a terminal:
    /// `worktree`, a registered worktree, or else the deepest one holding
    /// `caller`. It starts in `launch`, which must belong to that worktree,
    /// else in `caller` if that does, else at the worktree's root. Changes
    /// nothing.
    ResolveTarget {
        #[serde(default)]
        worktree: Option<PathBuf>,
        caller: PathBuf,
        #[serde(default)]
        launch: Option<PathBuf>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename = "CtlResponse")]
pub enum Response {
    Panes(Box<crate::pane::Snapshot>),
    CallingShell {
        shell: crate::layout::ShellOrigin,
        target: crate::layout::LayoutTarget,
    },
    /// The app took it. Page loading is asynchronous.
    BrowserRequested,
    /// Sent to the app, which didn't say that it took it, as one from
    /// before it answered these doesn't.
    BrowserUnconfirmed,
    /// The page's answer to a `Browser` request.
    Browser(crate::BrowserReply),
    /// What came of a `Machines` request.
    Machines(Box<crate::MachineAnswer>),
    /// What came of a `Device` request.
    Device(Box<crate::DeviceReport>),
    Status(Status),
    Outbox(OutboxPage),
    ShuttingDown,
    /// What the retention pass deleted.
    Pruned(Pruned),
    /// The sessions whose idle runs are being stopped.
    IdleStopped(Vec<String>),
    /// The session continued, if one was.
    AutoContinued(Option<String>),
    /// The heartbeats were looked at.
    HeartbeatsRan,
    /// The watches were looked at and their due checks ended.
    WatchesRan,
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
    Live(Box<LiveState>),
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
    /// The project is registered.
    ProjectAdded {
        project_id: String,
        /// `git`, `folder` or `home`.
        kind: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renamed: Option<String>,
        root: String,
        worktrees: Vec<String>,
    },
    /// The project's display-name override was updated or cleared.
    ProjectRenamed {
        project_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renamed: Option<String>,
        root: String,
    },
    /// The project `ProjectOf` asked for.
    ProjectIs {
        project_id: String,
    },
    /// The target `ResolveTarget` asked for: the worktree, the directory
    /// to start in (`None`: the worktree's root) and the revision of its
    /// layout (`None`: it has none).
    TargetResolved {
        worktree: WorktreeRef,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        layout_rev: Option<LayoutRev>,
    },
    /// What a `StopRun` did.
    StopRequested(StopRequested),
    /// The jobs snapshot; `None` before the first sample.
    Jobs(Option<Box<crate::JobsSnapshot>>),
    /// What `Profiles` asked for.
    Profiles(ProfileReport),
    /// What `UnknownProfiles` asked for.
    UnknownProfiles(UnknownProfiles),
    /// What a `ProfileMove` changed.
    ProfileMoved(ProfileMoved),
    /// What a `ProfilePlace` changed.
    ProfilePlaced(ProfilePlaced),
    /// The request was accepted.
    Done,
    /// The request was refused or failed.
    Error(String),
}

/// Items of a session's timeline, in order. An empty page is the end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelinePage {
    /// Each item with its ordinal in the session.
    pub items: Vec<(u64, Item)>,
}

/// One item as `chasm ctl timeline` prints it: a header line, then the
/// body indented.
pub fn item_text(seq: u64, item: &Item) -> String {
    let mut out = format!("#{seq} {:?} {}", item.status, item.id.as_str());
    if !matches!(item.scope, ScopeId::Main {}) {
        let _ = write!(out, " in {:?}", item.scope);
    }
    let body = match &item.body {
        ItemBody::UserMessage {
            text,
            action,
            attachments,
            source,
            ..
        } => {
            let who = match source {
                Some(PromptSource::Agent { session, .. }) => format!("from {session}"),
                Some(PromptSource::Chasm { .. }) => "chasm".to_owned(),
                None => "user".to_owned(),
            };
            let mut line = match action {
                Some(action) => format!("{who} ({action}): {text}"),
                None => format!("{who}: {text}"),
            };
            for a in attachments {
                let _ = match a {
                    chasm_model::Attachment::Video { path, .. } => write!(line, " [Video: {path}]"),
                    chasm_model::Attachment::File { path, .. } => write!(line, " [File: {path}]"),
                    _ => match a.blob() {
                        Some(blob) => write!(line, " [{}: {blob}]", a.label()),
                        None => write!(line, " [{}]", a.label()),
                    },
                };
            }
            line
        }
        ItemBody::AssistantText { text, .. } => format!("assistant: {text}"),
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

/// Output lines of a run, read from its `out.bin`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailSnapshot {
    pub run_id: String,
    pub lines: Vec<TailLine>,
    /// Lines too long to return, in place of their bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<TailSkipped>,
    /// Where the next request continues: just past the last line returned
    /// or skipped.
    pub next_offset: u64,
    /// How the run ended, once every line up to its end is returned.
    #[serde(default)]
    pub ended: Option<RunState>,
    #[serde(default)]
    pub final_offset: Option<u64>,
}

/// A line of `out.bin` too long to return.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailSkipped {
    pub offset: u64,
    pub len: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailLine {
    /// Where the line starts in the run's `out.bin`.
    pub offset: u64,
    /// The line, with its `\n`.
    #[serde(with = "hex")]
    pub bytes: Vec<u8>,
}

/// Bytes as a hex string: output lines needn't be UTF-8.
mod hex {
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let mut text = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            text.push(char::from_digit((b >> 4) as u32, 16).unwrap());
            text.push(char::from_digit((b & 15) as u32, 16).unwrap());
        }
        s.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = <&str>::deserialize(d)?;
        let digit = |c: u8| {
            (c as char)
                .to_digit(16)
                .ok_or_else(|| D::Error::custom("not hex"))
        };
        text.as_bytes()
            .chunks(2)
            .map(|pair| match pair {
                [hi, lo] => Ok((digit(*hi)? << 4 | digit(*lo)?) as u8),
                _ => Err(D::Error::custom("odd hex length")),
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    /// Scanning sessions and reconciling the outbox.
    Recovering,
    /// Recovery finished and the scheduler is on. A blocked run still holds
    /// up its own session ([`Status::blocked_sessions`]).
    Ready,
    /// A scan or database error keeps the scheduler off until chasmd
    /// restarts ([`Status::blockers`]).
    Failed,
    /// chasmd has accepted `Shutdown`.
    ShuttingDown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub channel: String,
    pub epoch: u64,
    /// Persistent random identity of the daemon's database. Empty only when
    /// reported by an older daemon that predates store identities.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub store_id: String,
    /// Daemon process instance ID; rotates on every restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceId>,
    /// The daemon's spoken [`PROTOCOL`](crate::PROTOCOL).
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub protocol: u16,
    /// Build sequence number used for upgrade ordering.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub build_seq: u64,
    pub phase: Phase,
    /// Recovery has finished without a scan or database error, so sessions
    /// without a blocked run take new work. A blocked run holds up only its
    /// own session ([`Status::blocked_sessions`]).
    pub scheduler_enabled: bool,
    /// chasmd's build. A run whose shim reports another is from another
    /// build.
    #[serde(default)]
    pub build_id: Option<String>,
    /// What holds work up: recovery still running, a scan or database
    /// error, a stop, or a blocked run.
    #[serde(default)]
    pub blockers: Vec<String>,
    /// Sessions that take no new work because one of their runs is blocked.
    #[serde(default)]
    pub blocked_sessions: Vec<String>,
    /// chasmd has accepted `Shutdown` and is about to exit.
    #[serde(default)]
    pub stopping: bool,
    /// chasmd keeps the machine from sleeping while it is idle, as an agent
    /// works.
    #[serde(default)]
    pub keeping_awake: bool,
    /// The `PATH` chasmd gives the terminals and agents it starts, before
    /// a profile or an `.envrc` changes it, if it is UTF-8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub runs: Vec<RunStatus>,
    pub outbox: OutboxCounts,
}

/// How many outbox rows have each status. [`Request::Outbox`] lists them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxCounts {
    pub pending: u64,
    /// Pending rows waiting for the shim's `WriteAck`.
    pub awaiting_ack: u64,
    pub written: u64,
    pub uncertain: u64,
    pub failed: u64,
    pub unsent: u64,
}

/// The most outbox rows one [`Request::Outbox`] answers with.
pub const OUTBOX_PAGE: u32 = 1000;

/// Outbox rows in the order they were enqueued.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxPage {
    pub entries: Vec<OutboxEntry>,
    /// The `after` of the next page, while rows may follow.
    pub next: Option<i64>,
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
    /// When the child started, in microseconds since the epoch, while
    /// attached: with its pid, it tells the child from a later process
    /// that reuses the pid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_start_us: Option<u64>,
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
    /// A blocked run's recovery keeps trying to attach: the shim holds its
    /// lock and may yet answer.
    #[serde(default)]
    pub retrying: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename = "CtlRunState")]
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
    pub status: IntentStatus,
    /// Pending and waiting for the shim's `WriteAck`.
    #[serde(default)]
    pub awaiting_ack: bool,
}

impl Status {
    /// `key=value` lines, one per daemon field and run, and one of outbox
    /// counts.
    pub fn to_lines(&self) -> String {
        let mut out = String::new();
        let phase = match self.phase {
            Phase::Recovering => "recovering",
            Phase::Ready => "ready",
            Phase::Failed => "failed",
            Phase::ShuttingDown => "shutting_down",
        };
        let _ = writeln!(out, "pid={}", self.pid);
        let _ = writeln!(out, "channel={}", self.channel);
        let _ = writeln!(out, "epoch={}", self.epoch);
        let _ = writeln!(out, "phase={phase}");
        let _ = writeln!(out, "scheduler_enabled={}", self.scheduler_enabled);
        if let Some(build_id) = &self.build_id {
            let _ = writeln!(out, "build_id={build_id}");
        }
        if !self.store_id.is_empty() {
            let _ = writeln!(out, "store_id={}", self.store_id);
        }
        if let Some(instance) = &self.instance {
            let _ = writeln!(out, "instance={instance}");
        }
        if self.protocol != 0 {
            let _ = writeln!(out, "protocol={}", self.protocol);
        }
        if self.build_seq != 0 {
            let _ = writeln!(out, "build_seq={}", self.build_seq);
        }
        if self.stopping {
            let _ = writeln!(out, "stopping=true");
        }
        if self.keeping_awake {
            let _ = writeln!(out, "keeping_awake=true");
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
                // A failed agent spawn pauses its session; a terminal has
                // no pause.
                RunState::SpawnFailed if run.kind == Some(ShimKind::Pty) => "spawn_failed".into(),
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
        let c = &self.outbox;
        let _ = writeln!(
            out,
            "outbox pending={} awaiting_ack={} written={} uncertain={} failed={} unsent={}",
            c.pending, c.awaiting_ack, c.written, c.uncertain, c.failed, c.unsent
        );
        out
    }
}

impl OutboxEntry {
    /// A `key=value` line.
    pub fn to_line(&self) -> String {
        format!(
            "intent id={} session={} run={} status={}{}\n",
            self.intent_id,
            self.session_id,
            self.run_id,
            self.status,
            if self.awaiting_ack {
                " awaiting_ack=true"
            } else {
                ""
            }
        )
    }
}

fn opt(v: Option<i32>) -> String {
    v.map_or_else(|| "-".into(), |v| v.to_string())
}

fn is_zero_u16(n: &u16) -> bool {
    *n == 0
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// What the retention pass deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pruned {
    pub receipts: u64,
    pub outbox: u64,
    pub prompts: u64,
    pub payloads: u64,
    pub resume_attempts: u64,
    pub transcript_copies: u64,
    pub attachments: u64,
    /// Checkpoint refs no rewind can use.
    #[serde(default)]
    pub checkpoints: u64,
    /// Bytes of the files deleted.
    pub file_bytes: u64,
}

impl Pruned {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl fmt::Display for Pruned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "receipts={} outbox={} prompts={} payloads={} resume_attempts={} \
             transcript_copies={} attachments={} checkpoints={} file_bytes={}",
            self.receipts,
            self.outbox,
            self.prompts,
            self.payloads,
            self.resume_attempts,
            self.transcript_copies,
            self.attachments,
            self.checkpoints,
            self.file_bytes
        )
    }
}

pub use chasm_model::InterruptReason;

/// How a resumed session's provider transcript compared with what chasm
/// recorded of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Match,
    Restored,
    Diverged,
    Unavailable,
}

impl Check {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Restored => "restored",
            Self::Diverged => "diverged",
            Self::Unavailable => "unavailable",
        }
    }
}

/// What a `StopRun` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopRequested {
    /// The stop is recorded.
    Accepted,
    /// It was recorded before; `completed` if it has completed.
    Again { completed: bool },
    /// The run's end was recorded before the stop was asked for, so there
    /// is nothing to stop and its end isn't exempt from attention.
    Ended,
}

/// Where an outbox intent, a write to a run's stdin, got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntentStatus {
    Pending,
    Written,
    Uncertain,
    Failed,
    /// The run never recorded a child, or its child had already exited, so
    /// the intent can't have reached one. Whatever it belongs to can be
    /// retried with a new intent.
    Unsent,
}

impl IntentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Written => "written",
            Self::Uncertain => "uncertain",
            Self::Failed => "failed",
            Self::Unsent => "unsent",
        }
    }

    /// The status [`Self::as_str`] names.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => Self::Pending,
            "written" => Self::Written,
            "uncertain" => Self::Uncertain,
            "failed" => Self::Failed,
            "unsent" => Self::Unsent,
            _ => return None,
        })
    }
}

impl fmt::Display for IntentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What `chasm ctl profile list` prints.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileReport {
    /// The configured profiles, by ID; none without profiles.
    pub profiles: Vec<String>,
    /// Each project's root and profile, `None` while it's yet to be
    /// chosen.
    pub projects: Vec<(String, Option<String>)>,
    /// Each place a profile was chosen for, and the profile.
    pub places: Vec<(String, String)>,
    pub unknown: UnknownProfiles,
}

/// Rows owned by a profile the config doesn't have, as one removed or
/// renamed leaves them: they open nothing until it's back, or moved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownProfiles {
    pub sessions: u64,
    pub projects: u64,
    pub places: u64,
    /// The profile IDs they name.
    pub ids: Vec<String>,
}

impl UnknownProfiles {
    pub fn is_empty(&self) -> bool {
        self.sessions + self.projects + self.places == 0
    }
}

impl fmt::Display for UnknownProfiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} sessions, {} projects and {} places belong to profiles not in the config \
             ({}); add the profile back, or move the projects with chasm ctl profile move",
            self.sessions,
            self.projects,
            self.places,
            self.ids.join(", ")
        )
    }
}

/// What a project move changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileMoved {
    pub root: String,
    pub from: Option<String>,
    pub to: String,
}

/// What choosing a place's profile changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProfilePlaced {
    /// The project rooted there, which had no profile yet, is the
    /// profile's.
    Project { root: String },
    /// New sessions and shells in the place, and the projects registered
    /// there, are the profile's.
    Place { path: String },
}

#[cfg(test)]
mod tests {
    use chasm_model::{OpenRequest, Request as ModelRequest};

    use super::*;
    use crate::{FetchId, ServerMsg, wire};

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
        let msg = ServerMsg::CtlResult {
            req: FetchId(1),
            response: Box::new(Response::Live(Box::new(live.clone()))),
        };
        let frame = wire::encode(&msg).unwrap();
        let back = wire::read::<ServerMsg>(&mut frame.as_slice())
            .unwrap()
            .unwrap();
        let ServerMsg::CtlResult { response, .. } = back else {
            panic!()
        };
        assert_eq!(*response, Response::Live(Box::new(live)));
    }

    #[test]
    fn only_a_failed_agent_spawn_reads_as_paused() {
        let run = |kind| RunStatus {
            session_id: "s".into(),
            run_id: "r".into(),
            state: RunState::SpawnFailed,
            signaled: Vec::new(),
            detail: String::new(),
            kind,
            build_id: None,
            child_start_us: None,
            title: None,
            cwd: None,
            fg: None,
            spool_broken_at: None,
            retrying: false,
        };
        let status = Status {
            pid: 1,
            channel: "test".into(),
            epoch: 1,
            store_id: String::new(),
            instance: None,
            protocol: 0,
            build_seq: 0,
            phase: Phase::Ready,
            scheduler_enabled: true,
            build_id: None,
            blockers: Vec::new(),
            blocked_sessions: Vec::new(),
            stopping: false,
            keeping_awake: false,
            path: None,
            runs: vec![run(Some(ShimKind::Agent)), run(Some(ShimKind::Pty))],
            outbox: OutboxCounts::default(),
        };
        let lines = status.to_lines();
        assert!(
            lines.contains("state=spawn_failed paused=true kind=agent"),
            "{lines}"
        );
        assert!(lines.contains("state=spawn_failed kind=pty"), "{lines}");
    }

    #[test]
    fn tail_lines_keep_their_bytes() {
        let line = TailLine {
            offset: 3,
            bytes: b"\xff{\"a\":1}\n".to_vec(),
        };
        let json = serde_json::to_string(&line).unwrap();
        assert_eq!(serde_json::from_str::<TailLine>(&json).unwrap(), line);
    }
}
