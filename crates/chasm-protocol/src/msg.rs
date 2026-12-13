//! Top-level messages.

use chasm_model::{ActionId, InstanceId, SessionId, TerminalId};
use serde::{Deserialize, Serialize};

use crate::action::{ActResult, Action};
use crate::fetch::{FetchBody, FetchError, FetchReq};
use crate::index::{AttentionReason, DaemonPhase, WorktreeRef};
use crate::topic::{Op, PageCursor, SubId, TimelineRow, Topic, TopicSnapshot};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// The first message on a connection. Its shape never changes across
    /// protocol versions, so any later client can reach any earlier chasmd.
    Hello {
        protocol_min: u16,
        protocol_max: u16,
        channel: String,
        client: ClientKind,
        build_id: String,
        /// Release ordinal of the build; its compile time in dev builds.
        build_seq: u64,
    },
    /// `sub` is chosen by the client and never used again on its
    /// connection, not even after an `Unsubscribe`: chasmd drops the
    /// subscription asynchronously, so a reused ID could delete the new one.
    /// chasmd closes a connection that reuses one.
    Subscribe {
        sub: SubId,
        topic: Topic,
    },
    Unsubscribe {
        sub: SubId,
    },
    /// Asks for the page before `cursor`, answered in-stream with
    /// [`ServerMsg::PageAdded`]. chasmd answers only a cursor that is the
    /// subscription's current window start, the `older` of its latest
    /// snapshot or page; any other cursor of the current epoch was sent
    /// before a reset the client hasn't seen yet, and is ignored.
    LoadOlder {
        sub: SubId,
        cursor: PageCursor,
    },
    Fetch {
        req: FetchId,
        what: FetchReq,
    },
    Act {
        action_id: ActionId,
        action: Action,
    },
    /// Asks chasmd to exit so a newer build can replace it. Refused when
    /// `build_seq` is older than chasmd's own. Its shape never changes across
    /// protocol versions, so any later client can ask any earlier chasmd to
    /// make way.
    ShutdownForUpgrade {
        build_seq: u64,
    },
    /// An administrative request from `chasm ctl`, answered by
    /// [`ServerMsg::CtlResult`].
    Ctl {
        req: FetchId,
        request: Box<crate::ctl::Request>,
    },
    /// A window of the app became active: a hint to refresh what chasmd
    /// reads from elsewhere, such as pull requests, if it is stale. Not
    /// answered.
    Focused {},
    /// Has chasmd sample the jobs of these worktrees, or all of them, every
    /// 2 s instead of every 15 s, and with `ports`, read the ports chasm's
    /// own jobs listen on every 3 s, for as long as this connection is
    /// open or until its next `WatchJobs`; empty and not `all` watches no
    /// worktree. Not answered.
    WatchJobs {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        worktrees: Vec<WorktreeRef>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all: bool,
        /// Something showing ports is in view.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ports: bool,
    },
    /// What the app has on screen, sent when it changes, for as long as
    /// this connection is open: chasmd doesn't remove on merge a worktree
    /// an app shows, or whose session or terminal it shows. Not answered.
    Showing {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        worktrees: Vec<WorktreeRef>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sessions: Vec<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        terminals: Vec<TerminalId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientKind {
    /// The GPUI app; one per channel.
    App,
    /// `chasm ctl`, which acts and fetches but needn't subscribe.
    Ctl,
}

/// Correlates a [`ClientMsg::Fetch`] with its [`ServerMsg::FetchResult`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FetchId(pub u32);

/// A one-shot request to show a browser beside a chat. Only the app
/// receives it. It is never stored in the workspace or replayed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenBrowser {
    pub session: SessionId,
    /// Omit to keep the current side. New panes start on the right.
    pub split: Option<crate::layout::Direction>,
    /// Omit to reveal the current page or the server picker.
    pub url: Option<crate::BrowserUrl>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    OpenBrowser(OpenBrowser),
    /// Accepts a `Hello`.
    Welcome {
        /// The protocol both sides speak: the highest in both ranges.
        protocol: u16,
        instance: InstanceId,
        build_id: String,
        build_seq: u64,
        /// Changes when cached projections are rebuilt; the client then drops
        /// every item-derived cache.
        projection_epoch: u64,
        phase: DaemonPhase,
    },
    /// Refuses a `Hello` or a `ShutdownForUpgrade`. After refusing a
    /// `Hello` for a protocol mismatch, chasmd accepts only
    /// `ShutdownForUpgrade` on the connection, then closes it; any other
    /// refusal closes it at once. Its shape never changes across protocol
    /// versions.
    Refused {
        reason: Refusal,
    },
    /// A subscription's whole state. Follows `Subscribe` and every `Reset`.
    Snapshot {
        sub: SubId,
        seq: u64,
        body: TopicSnapshot,
    },
    Delta {
        sub: SubId,
        seq: u64,
        ops: Vec<Op>,
    },
    /// Rows older than everything the subscription has shown, oldest first.
    PageAdded {
        sub: SubId,
        seq: u64,
        rows: Vec<TimelineRow>,
        /// The cursor for the next older page; `None` at the start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        older: Option<PageCursor>,
    },
    /// The subscription's state is discarded; a `Snapshot` follows.
    Reset {
        sub: SubId,
        reason: ResetReason,
    },
    FetchResult {
        req: FetchId,
        body: Result<FetchBody, FetchError>,
    },
    /// A merge has joined the queue for its target. Its Ack follows
    /// once the merge runs or is refused.
    MergeWaiting {
        action_id: ActionId,
        into: String,
        ahead: usize,
    },
    /// The outcome of an action, sent after the ops it caused.
    Ack {
        action_id: ActionId,
        result: ActResult,
    },
    /// A new attention cause arose: an edge event, sent after the `Index`
    /// row update it brings, if any. The row shows the session's most
    /// pressing cause, which may be another. Never in a snapshot, and
    /// never for a cause that was there when chasmd started or that it
    /// finds catching up.
    AttentionRaised {
        /// Stable for the cause, so the client posts it once.
        cause_id: String,
        session: SessionId,
        /// When the cause arose, in evidence time.
        at_ms: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<AttentionReason>,
    },
    /// An attention cause went: resolved, superseded, seen or lapsed. An
    /// edge event like [`Self::AttentionRaised`], sent after the `Index`
    /// row; a cause there when chasmd started clears too.
    AttentionCleared {
        cause_id: String,
        session: SessionId,
        /// When chasmd saw it go.
        at_ms: i64,
    },
    /// A program in terminal `terminal` asked for a desktop notification
    /// (OSC 9 or 777), with an empty `title` if it gave none. Sent once,
    /// live: never in a snapshot or again on reconnecting; a burst between
    /// two of chasmd's looks at the terminal sends only the last.
    TerminalNotice {
        terminal: TerminalId,
        title: String,
        body: String,
    },
    /// chasmd removed a worktree because its pull request merged. Sent
    /// once, live, to apps: never in a snapshot or again on reconnecting.
    WorktreeRemoved {
        worktree: WorktreeRef,
        branch: String,
        /// The pull request's number and URL.
        pr: u64,
        pr_url: String,
        /// The snapshot that restores it.
        snapshot: String,
    },
    /// Recovery finished; chasmd accepts actions.
    DaemonReady {},
    /// The answer to a [`ClientMsg::Ctl`].
    CtlResult {
        req: FetchId,
        response: Box<crate::ctl::Response>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// No protocol in common; chasmd speaks `min..=max`. Its build tells the
    /// client whether to replace chasmd or to restart itself.
    Protocol {
        min: u16,
        max: u16,
        build_id: String,
        build_seq: u64,
    },
    /// The requester's build is older than chasmd's.
    OlderBuild { build_seq: u64 },
    /// The hello names another channel.
    WrongChannel { channel: String },
    /// Another app holds this channel's UI lock.
    UiLocked {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResetReason {
    /// Too many bytes queued for the subscription.
    SlowConsumer {},
    /// A `LoadOlder` cursor is from another epoch.
    StaleCursor {},
    /// The session was rewound or a rewind undone: its timeline was
    /// projected again.
    Rewound {},
}
