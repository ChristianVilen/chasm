//! Top-level messages.

use chasm_model::status_bar::Focus;
use chasm_model::{ActionId, InstanceId, SessionId, TerminalId};
use serde::{Deserialize, Serialize};

use crate::action::{ActResult, Action};
use crate::fetch::{FetchBody, FetchError, FetchReq};
use crate::index::{AttentionReason, DaemonPhase, WorktreeRef};
use crate::topic::{Op, PageCursor, SubId, TimelinePos, TimelineRow, Topic, TopicSnapshot};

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
        /// The page reaches back to this position if it can: past a page's
        /// usual rows, but not past the bytes of a few.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<TimelinePos>,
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
    /// Where the user is in the app, for the status bar items that ask,
    /// sent when it changes. It holds until the next one, also once this
    /// connection is gone; from any other client than the app it is
    /// ignored. Not answered.
    StatusFocus {
        focus: Focus,
    },
    /// The app's answer to [`ServerMsg::BrowserCall`] `call`, or to an
    /// [`OpenBrowser`] with that number: the page's reply or why there is
    /// none.
    BrowserReply {
        call: u64,
        result: Result<BrowserReply, String>,
    },
    /// The app's answer to the [`ServerMsg::MachineCall`] of this ID.
    MachineReply {
        id: ActionId,
        result: Box<Result<crate::MachineAnswer, String>>,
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
    /// The app answers with [`ClientMsg::BrowserReply`] under this number,
    /// once it took the request or to say why it can't. An app that
    /// doesn't know the field doesn't answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<u64>,
}

/// An agent's request to read or act on the page in a chat's browser.
/// Only the app receives it, and answers with [`ClientMsg::BrowserReply`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCall {
    pub session: SessionId,
    pub command: BrowserCommand,
}

/// What a [`BrowserCall`] does. A `target` is an element reference from
/// the latest snapshot, such as `e12`, or a CSS selector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserCommand {
    /// The page as an outline of its visible elements, with references.
    Snapshot {},
    /// The visible part of the page as a PNG in a new temporary file, whose
    /// path is the reply, or for a chat on a server, in its
    /// [`BrowserReply::picture`]. A page out of view takes `size` and
    /// `theme` first, and keeps them until it is shown.
    Screenshot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<crate::PageSize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        theme: Option<crate::PageTheme>,
    },
    Click {
        target: String,
    },
    /// Replaces a field's text.
    Fill {
        target: String,
        text: String,
    },
    /// A key, such as `Enter` or `a`, sent to `target` or else to the
    /// focused element.
    Press {
        #[serde(default)]
        target: Option<String>,
        key: String,
    },
    /// A JavaScript expression evaluated in the page, awaited if a promise.
    Eval {
        expression: String,
    },
    /// The page's console messages and errors since it loaded, and since
    /// the last read with `clear`.
    Console {
        #[serde(default)]
        clear: bool,
    },
    Reload {},
    /// Waits until the page shows `what`, or no longer does if `gone`, for
    /// `limit_ms` at most and [`Self::MAX_WAIT_MS`] whatever it says. It
    /// ends early with [`ServerMsg::BrowserCallEnded`].
    Wait {
        what: PageSight,
        #[serde(default)]
        gone: bool,
        limit_ms: u32,
    },
}

impl BrowserCommand {
    pub const MAX_WAIT_MS: u32 = 120_000;

    /// How long a [`Self::Wait`] may go on; `None` for any other command.
    pub fn wait_limit(&self) -> Option<std::time::Duration> {
        let Self::Wait { limit_ms, .. } = self else {
            return None;
        };
        let ms = (*limit_ms).min(Self::MAX_WAIT_MS);
        Some(std::time::Duration::from_millis(ms.into()))
    }
}

/// What a [`BrowserCommand::Wait`] looks for among what the page shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageSight {
    /// An element, by a reference from a snapshot or a CSS selector.
    Element { target: String },
    /// A text, in any case and with any white space between its words.
    Text { text: String },
}

/// What the page answered a [`BrowserCall`], as text for the agent. Its
/// `Debug` leaves out the text, which may hold the page's private URL.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserReply {
    pub text: String,
    /// What the page's console got while the call ran, kept apart from
    /// `text` so the answer stays the agent's to parse.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub log: String,
    /// The name, a lowercase hex SHA-256, of the picture that the app put
    /// among the server's page pictures for this answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

impl std::fmt::Debug for BrowserReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "BrowserReply {{ {} bytes, {} bytes logged }}",
            self.text.len(),
            self.log.len()
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    OpenBrowser(OpenBrowser),
    /// An agent's request for the page in a chat's browser, sent only to
    /// the app, which answers with [`ClientMsg::BrowserReply`] under the
    /// same `call`.
    BrowserCall {
        call: u64,
        request: BrowserCall,
    },
    /// Whoever made the [`ServerMsg::BrowserCall`] `call` is gone, so a
    /// [`BrowserCommand::Wait`] ends. Any other command runs on, and an
    /// answer is ignored.
    BrowserCallEnded {
        call: u64,
    },
    /// A command's call on other machines, sent only to the app, which
    /// answers with [`ClientMsg::MachineReply`].
    MachineCall(Box<crate::MachineCall>),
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
        /// Persistent random identity of the daemon's database.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        store_id: String,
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
