//! One-shot requests, outside any subscription.

use chasm_model::{ActionId, Harness, Hunk, ItemId, SessionId, TerminalId, ToolKind};
use serde::{Deserialize, Serialize};

/// What moving a session to another worktree means now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveOptions {
    /// Why it can't move at all, in a few words for a disabled menu item.
    /// The other fields are empty then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// The branch it is on, or its directory's name without one.
    pub from: String,
    /// The path of its worktree.
    pub from_path: String,
    /// What a new branch starts from by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// How many files of its worktree have uncommitted changes, ignored
    /// ones aside, and the paths of the first of them.
    #[serde(default)]
    pub changed: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Why those changes can't come along to a new branch, if there are
    /// any and they can't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes_blocked: Option<String>,
    /// The background tasks the move stops, each as its command or
    /// description.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<String>,
    /// The move would wait for a running turn or an open request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum CiCommand {
    Watch {
        head: Option<String>,
        success: Option<bool>,
        after_run: Option<String>,
        takeover: Option<String>,
    },
    /// Watches `target` whatever is checked out; the rest is as in `Watch`.
    WatchTarget {
        target: CiTarget,
        /// The directory whose GitHub repository `target` is in.
        dir: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        success: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_run: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        takeover: Option<String>,
    },
    Status,
    Stop {
        generation: Option<String>,
    },
}

/// What a CI watch follows when it is named outright. chasmd stores it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CiTarget {
    /// Every check on the commit a GitHub branch points at.
    Branch { name: String },
    /// Every check on the commit a tag names.
    Tag { name: String },
    /// A GitHub Actions workflow run, in its latest attempt.
    Run { id: u64 },
}
use crate::index::is_default;
use crate::index::{ProjectId, WorktreeRef};
use crate::msg::FetchId;
use crate::review::{PlacedThread, PullRef, ThreadSpot};
use crate::topic::{TimelinePos, TimelineRow};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FetchReq {
    Ci {
        session: SessionId,
        command: CiCommand,
    },
    Secret {
        session: SessionId,
        request: crate::secret::Request,
    },
    /// Never replayed or stored in action history.
    Interaction {
        session: SessionId,
        request: chasm_model::RequestId,
        decision: crate::interaction::Decision,
    },
    /// Refresh the run's MCP servers, or begin a sign-in for one of them.
    /// Unlike actions, a fetch is never replayed on reconnect.
    Mcp {
        session: SessionId,
        run: crate::RunSeq,
        sign_in: Option<crate::McpKey>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        callback: Option<crate::BrowserAuth>,
    },
    /// A chunk of an item's full content (a tool output beyond its preview),
    /// starting `offset` UTF-8 bytes in, at most `max` bytes, cut at a
    /// character boundary.
    ItemContent {
        session: SessionId,
        item: ItemId,
        offset: u64,
        max: u32,
    },
    /// Image `index` of those the tool call `item` showed the agent
    /// ([`chasm_model::ToolResult::images`]), as a file; `NotFound` when
    /// chasmd no longer has it.
    ToolImage {
        session: SessionId,
        item: ItemId,
        index: u32,
    },
    /// The last `tail` main-scope rows of a session, those before
    /// `before` if given, and with `preview` a [`PeekPreview`] of it. A
    /// preview needs no rows: send `tail: 0`.
    Peek {
        session: SessionId,
        tail: u32,
        #[serde(default, skip_serializing_if = "is_default")]
        preview: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<TimelinePos>,
    },
    /// The main-scope prompts of `session` before `before`, oldest first:
    /// those on pages a subscription hasn't loaded, for its chat's list of
    /// prompts.
    SessionPrompts {
        session: SessionId,
        before: TimelinePos,
    },
    /// What request `request` of `session` asked, and how it was answered
    /// if it was: a [`RequestOutcome`], for another session's chat that
    /// tells of it.
    RequestOutcome {
        session: SessionId,
        request: chasm_model::RequestId,
        /// The request's texts whole, to answer it by; else cut to
        /// [`RequestOutcome::TEXT_CHARS`].
        #[serde(default, skip_serializing_if = "is_default")]
        whole: bool,
    },
    /// Up to `limit` past sessions of any harness matching `query`, best
    /// matches first: those with a title, directory or message
    /// containing every word of it, the last word as a prefix unless the
    /// query ends in whitespace. An empty query lists the latest sessions.
    /// chasmd answers only a connection's latest search; one it skips for
    /// a later one fails as [`FetchError::Superseded`].
    SearchHistory {
        query: String,
        limit: u32,
        /// Only this profile's sessions; `None` searches every configured
        /// profile's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    /// A page of up to `limit` past sessions matching `query` and
    /// `filter`, in `order`, after `after`. A session matches with every
    /// word of the query in its title, directory and messages together, in
    /// any spacing (`browser mcp` and `browsermcp`), the last word as a
    /// prefix; one missing a word ([`HistoryHit::missing`]) is listed only
    /// when it matches nearly as well as the best. chasmd answers only a connection's latest browse; one it skips
    /// fails as [`FetchError::Superseded`].
    BrowseHistory {
        query: String,
        #[serde(default, skip_serializing_if = "HistoryFilter::is_empty")]
        filter: HistoryFilter,
        /// The `next` of the page before; none for the first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<HistoryCursor>,
        limit: u32,
        #[serde(default, skip_serializing_if = "HistoryOrder::is_newest")]
        order: HistoryOrder,
    },
    /// A past session as a search lists it, without a snippet;
    /// `NotFound` when the history doesn't hold it.
    HistorySession { harness: Harness, native_id: String },
    /// Up to `limit` indexed prompts, replies, tool calls and context
    /// notices of a past session, the newest, or those before message
    /// `before`; `NotFound` when the history doesn't hold the session. chasmd
    /// answers only a connection's latest; one it skips fails as
    /// [`FetchError::Superseded`].
    HistoryMessages {
        harness: Harness,
        native_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<i64>,
        limit: u32,
        /// A message the answer reaches back to if it can, past `limit`
        /// but not past what a frame holds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<i64>,
    },
    /// Where the timeline of `session` shows the message a search found
    /// ([`HistorySnippet::message`]) in the past session it runs;
    /// `NotFound` when it doesn't, as after a rewind. chasmd answers only
    /// a connection's latest; one it skips fails as
    /// [`FetchError::Superseded`].
    FindMessage {
        session: SessionId,
        harness: Harness,
        native_id: String,
        message: i64,
        /// [`HistorySnippet::find`], which tells apart the timeline's items
        /// when the harness wrote several as one message.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        find: Vec<String>,
    },
    /// Where the timeline of `session` shows what sent `prompt`, a prompt of
    /// another session, answered as [`FetchBody::FindMessage`]. Of a
    /// message its agent sent, that is the command that sent it, else the
    /// prompt of the turn that did; of a report on the session, the end of
    /// the turn or the request it is on. `NotFound` when the timeline has
    /// none of these, as after a rewind.
    FindSending {
        session: SessionId,
        prompt: chasm_model::ActionId,
    },
    /// What deleting a past session ([`Action::DeleteHistory`]) would move
    /// to the Trash and remove from chasm, or why it would be refused.
    ///
    /// [`Action::DeleteHistory`]: crate::Action::DeleteHistory
    HistoryDeletion { harness: Harness, native_id: String },
    /// What sessions used, those run outside chasm included. Asking has
    /// what they wrote since the last ask read, for the next answer.
    /// chasmd answers only a connection's latest; one it skips fails as
    /// [`FetchError::Superseded`].
    Usage { query: crate::UsageQuery },
    /// What removing `worktree` would lose, and the token a
    /// [`RemoveWorktree`](crate::Action::RemoveWorktree) names it by.
    InspectWorktree { worktree: WorktreeRef },
    /// Whether `session` can move to another worktree, and what moving it
    /// means, for asking the user where to
    /// ([`MoveSession`](crate::Action::MoveSession)).
    MoveOptions { session: SessionId },
    /// The worktrees of `project`, else of every project, that cleanup
    /// lists: every one but a project's main worktree and locked ones,
    /// with why it could go and, for those with a reason, what holds it
    /// by a light pass that hashes nothing and scans no process.
    CleanupCandidates { project: Option<ProjectId> },
    /// What `worktree`'s checkout takes on disk, and its linked folders.
    /// An answer is kept for five minutes unless `fresh`, and until the
    /// project's worktrees change.
    WorktreeSize {
        worktree: WorktreeRef,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fresh: bool,
    },
    /// `worktree`'s branch against its base, and up to `limit` of the
    /// commits only it has, for telling whether it is done with.
    WorktreeLog { worktree: WorktreeRef, limit: u32 },
    /// The project's snapshots of removed worktrees, newest first. Expired
    /// ones are deleted first.
    RemovedWorktrees {
        project: ProjectId,
        /// Tell which hold nothing the project's base branch lacks
        /// ([`RemovedWorktree::landed`]), which takes longer.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        landed: bool,
    },
    /// Up to `limit` prompts the user sent to `sessions`, for the composer
    /// to recall: each session's newest first, the sessions in the order
    /// given, a text sent again only where it first appears. Sessions
    /// chasmd doesn't know have none.
    PromptHistory {
        sessions: Vec<SessionId>,
        limit: u32,
    },
    /// An automation with its prompt and up to `limit` of its runs, newest
    /// first, older than `before` if given.
    Automation {
        automation: crate::AutomationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<crate::AutomationRunId>,
        limit: u32,
    },
    /// The wake-ups of `session`, live ones by next slot, then ended
    /// ones, latest first.
    #[serde(rename = "Heartbeats")]
    Wakeups { session: SessionId },
    /// The watches of `scope`.
    Watches { scope: crate::WatchScope },
    /// One of `session`'s watches with its spec and recent checks.
    Watch {
        session: SessionId,
        watch: crate::WatchId,
    },
    /// Up to `limit` of `session`'s findings, of `watch` alone if given,
    /// newest first, older than `before` if given, each with all its
    /// items.
    WatchFindings {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch: Option<crate::WatchId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<crate::FindingId>,
        limit: u32,
    },
    /// The open pull requests of the project's GitHub repository (that of
    /// its `upstream` remote, else `origin`, else its only GitHub remote),
    /// read with `gh`: those awaiting the user's review first, then the
    /// most recently updated. `Internal` with why when `gh` is missing, not
    /// signed in, or the project has no GitHub remote.
    PullRequests { project: ProjectId },
    /// The project's open issues and pull requests as chasmd last read them,
    /// without asking GitHub again.
    GithubInbox { project: ProjectId },
    /// Issues and pull requests of the project's GitHub repository, to
    /// refer to in a prompt. Without `find`, the open ones chasmd last
    /// read, whatever the project's level counts, without asking GitHub.
    /// With it, those GitHub finds now, open or not: the one of that
    /// number, or those with its words in their title. None for a project
    /// that isn't on GitHub or whose level is Off; `Internal` when GitHub
    /// can't be asked.
    GithubReferences {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        find: Option<String>,
    },
    /// The names of the project's local branches, the checked-out ones
    /// too, for choosing what a new worktree starts from.
    Branches { project: ProjectId },
    /// The branches a new worktree of the project can check out, local and
    /// of its remotes, as git last fetched them. With `ask_remotes`, each
    /// remote is asked which it has now, which takes as long as they do.
    CheckoutBranches {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "is_default")]
        ask_remotes: bool,
    },
    /// The `.env` files git ignores in the project's main checkout that a
    /// new worktree starts without, as nothing in its `.chasm.yaml` or the
    /// config's defaults copies or links them. Only their names are read.
    MissingEnv { project: ProjectId },
    /// The repositories the user may open: the registered projects whose
    /// root is still there, and the git repositories directly under
    /// chasmd's project roots, by path.
    Repos {},
    /// What adding the directory `path`, absolute, as a project root would
    /// list, or why it can't be one.
    RootPreview { path: String },
    /// The models a new session of `harness` in `cwd` can start on, as
    /// its agent lists them (the composer's picker's list), for checking
    /// a model or effort before anything starts: the list last read for
    /// that directory, or one read now if there is none. Answered at
    /// once, with none, for a harness whose models chasm knows without its
    /// agent; `Internal` with why when the harness can't start there.
    StartModels { harness: Harness, cwd: String },
    /// What a new session of `harness` in `project` starts with here where
    /// nothing chooses, on `model` if one is chosen, for a chat on another
    /// machine that will start it.
    StartDefaults {
        project: ProjectId,
        /// The worktree it runs in; the project's root if none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        harness: Harness,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Lists the agent's models first if that wasn't done yet, which
        /// takes as long as the agent does.
        #[serde(default, skip_serializing_if = "is_default")]
        wait: bool,
    },
    /// What rewinding `session` to its prompt `to` would do, for the
    /// dialog that asks; see [`Action::Rewind`](crate::Action::Rewind).
    RewindPreview { session: SessionId, to: ItemId },
    /// What chasmd knows of `session` for a bug report.
    SessionInfo { session: SessionId },
    /// The files `scope` changes in `worktree`, and with `turns_of` the
    /// turns of that session there, to review. git is read off chasmd's
    /// locks, within a deadline.
    Changes {
        worktree: WorktreeRef,
        scope: ChangeScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turns_of: Option<SessionId>,
        /// Counts lines as `git diff -w` does; see
        /// [`ChangedFile::whitespace_only`].
        #[serde(default, skip_serializing_if = "is_default")]
        ignore_whitespace: bool,
    },
    /// The patch of one file [`FetchReq::Changes`] listed: `path`, at
    /// `old_path` before a rename or copy.
    ChangedFile {
        worktree: WorktreeRef,
        scope: ChangeScope,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_path: Option<String>,
        /// Leaves out changes to whitespace alone, as `git diff -w`.
        #[serde(default, skip_serializing_if = "is_default")]
        ignore_whitespace: bool,
    },
    /// Lines the patch of a file ([`FetchReq::ChangedFile`], asked the
    /// same way) leaves out as unchanged: `count` from line `start` on,
    /// from 1, as numbered in the file before. `ends` is the patch's, so
    /// lines of any other version are never answered: `NotFound` when the
    /// file is no longer that one.
    UnchangedLines {
        worktree: WorktreeRef,
        scope: ChangeScope,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_path: Option<String>,
        #[serde(default, skip_serializing_if = "is_default")]
        ignore_whitespace: bool,
        ends: PatchEnds,
        start: u32,
        count: u32,
    },
    /// Where `threads`, written on commit `head` of `pull`, which is into
    /// the branch at `base`, are in the worktree's files now, and for lines
    /// it removed, in what the branch's changes start from. Answered from
    /// the repository here; a commit it lacks is fetched after that.
    PlaceThreads {
        worktree: WorktreeRef,
        pull: PullRef,
        head: String,
        base: String,
        threads: Vec<ThreadSpot>,
    },
    /// Answered once the worktree's files or its index, HEAD or branches
    /// changed past `seen`, the `moved` of an earlier
    /// [`FetchBody::FilesMoved`] or [`FetchBody::GitState`] (0 for none),
    /// and they settled; or after a while without a change, or once
    /// [`FetchReq::FilesMovedEnd`] ends it, with `moved` as it was. Files
    /// git ignores don't count. A client keeps one asked while it shows the
    /// worktree's changes and reads them again when `moved` grows.
    FilesMoved { worktree: WorktreeRef, seen: u64 },
    /// What the git tool's writes name ([`crate::GitAct`]).
    GitState { worktree: WorktreeRef },
    /// The commits of `worktree` against its base, with what the timeline
    /// of its changes shows of them. Read again when
    /// [`FetchReq::FilesMoved`] says something moved: commits, the branch,
    /// the base, its remote branch and a rebase count.
    WorktreeHistory {
        worktree: WorktreeRef,
        /// The session whose latest turn [`WorktreeHistory::last_turn`]
        /// tells of.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
    },
    /// Ends the [`FetchReq::FilesMoved`] this connection asked as `req`,
    /// if it still waits. Answered [`FetchBody::FilesMovedEnded`] at once.
    FilesMovedEnd { req: FetchId },
    /// Read-only host and daemon identity metadata.
    HostInfo {},
    /// What the command of a [`RunPopup`](crate::Action::RunPopup) wrote to
    /// its result file so far; empty if nothing.
    PopupOutput { terminal: TerminalId },
    /// Runs a script of the asking app's own config, which chasmd's needn't
    /// have, and answers once it ended.
    RunScript { call: Box<crate::pane::Launch> },
    /// Where chasmd's config file is, made empty if it isn't there, for an
    /// editor to open.
    ConfigFile {},
    /// Durable status of a remote launch request by its logical ID,
    /// independent of ordinary action receipt expiry.
    LaunchStatus { request_id: crate::LaunchRequestId },
    /// Durable remote activity events strictly after `after_seq`, ordered
    /// ascending, clamped to [`MAX_REMOTE_ACTIVITY`](crate::MAX_REMOTE_ACTIVITY).
    /// Passing `limit: 0` initializes a baseline cursor without returning rows.
    ActivitySince { after_seq: u64, limit: u32 },
    /// Lists subdirectories of an absolute path on the destination host.
    BrowseDirectory {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        limit: u32,
    },
    /// The folders of the registered projects, all their worktrees
    /// included: what an app elsewhere may read files in.
    ProjectFolders {},
    /// What is at each of `paths`, absolute or starting with `~/`, at most
    /// [`MAX_FILE_FACTS`] of them.
    FileFacts { paths: Vec<String> },
    /// The commits that `hashes`, short or full and at most
    /// [`MAX_NAMED_COMMITS`], name in the repository of `worktree`, on any
    /// branch or none.
    NamedCommits {
        worktree: WorktreeRef,
        hashes: Vec<String>,
    },
    /// Validates a path on the destination host as a Git checkout or folder
    /// project without creating or modifying anything.
    ValidateCheckout { path: String },
    /// Read-only queries for repository pairings, transfer previews, status,
    /// prerequisite negotiation, and `Since departure` diffs.
    Transfer { query: Box<crate::TransferFetch> },
}

/// What a request asked and what became of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RequestOutcome {
    pub req: chasm_model::Request,
    /// When it was asked.
    pub opened_ms: i64,
    /// None while it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<chasm_model::Resolution>,
    /// Who answered it, when not the user in the session's own chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<AnsweredBy>,
}

impl RequestOutcome {
    /// The most characters of a text in a request not asked for whole.
    pub const TEXT_CHARS: usize = 300;
}

/// Who answered a request, when not the user in its session's own chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnsweredBy {
    /// The agent of `session`.
    Agent { session: SessionId },
    /// The user, in the chat of `session`.
    Chat { session: SessionId },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FetchBody {
    Ci {
        text: String,
    },
    Secret(crate::secret::Reply),
    Interaction {
        prompt: Option<Box<crate::interaction::Prompt>>,
        browser: Option<crate::BrowserAuth>,
    },
    /// Status is published on Live. Only the requester gets a browser URL.
    Mcp {
        browser: Option<crate::BrowserAuth>,
        #[serde(default, skip_serializing_if = "is_default")]
        callback_expected: bool,
    },
    ItemContent {
        text: String,
        offset: u64,
        /// The whole content's length in bytes.
        total: u64,
    },
    /// The file holding the image, which chasmd never writes again. It
    /// may delete it later to make room: ask again then.
    ToolImage {
        path: std::path::PathBuf,
    },
    Peek {
        rows: Vec<TimelineRow>,
        /// Present when asked for, even with nothing to show.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<PeekPreview>,
    },
    SessionPrompts {
        prompts: Vec<PromptSummary>,
    },
    RequestOutcome(Box<RequestOutcome>),
    SearchHistory {
        hits: Vec<HistoryHit>,
        /// The index is still reading the history for the first time, so
        /// older sessions may be missing.
        #[serde(default, skip_serializing_if = "is_default")]
        indexing: bool,
    },
    BrowseHistory {
        hits: Vec<HistoryHit>,
        /// Where the next page starts; none on the last.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<HistoryCursor>,
        #[serde(default, skip_serializing_if = "is_default")]
        indexing: bool,
    },
    HistorySession {
        hit: Box<HistoryHit>,
    },
    HistoryMessages {
        /// Oldest first.
        messages: Vec<HistoryMessage>,
        /// Messages before the first are indexed.
        #[serde(default, skip_serializing_if = "is_default")]
        earlier: bool,
    },
    FindMessage {
        item: ItemId,
        pos: TimelinePos,
    },
    HistoryDeletion {
        deletion: HistoryDeletion,
    },
    Usage {
        report: Box<crate::UsageReport>,
    },
    InspectWorktree {
        inspection: Box<WorktreeInspection>,
    },
    MoveOptions {
        options: MoveOptions,
    },
    CleanupCandidates {
        rows: Vec<CleanupCandidate>,
        /// Projects that couldn't be read, with why; their rows are
        /// missing.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        failed: Vec<(ProjectId, String)>,
    },
    WorktreeSize {
        size: WorktreeSize,
    },
    WorktreeLog {
        log: WorktreeLog,
    },
    RemovedWorktrees {
        snapshots: Vec<RemovedWorktree>,
        /// The base branch they were compared with, if asked and known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    PromptHistory {
        prompts: Vec<String>,
    },
    Automation {
        automation: Box<crate::AutomationDetail>,
    },
    #[serde(rename = "Heartbeats")]
    Wakeups {
        #[serde(rename = "heartbeats")]
        wakeups: Vec<crate::Wakeup>,
    },
    Watches {
        watches: Vec<crate::WatchSummary>,
    },
    Watch {
        watch: Box<crate::WatchDetail>,
    },
    WatchFindings {
        /// Newest first.
        findings: Vec<crate::WatchFinding>,
        /// Older ones remain: ask again with `before` the last one's ID.
        #[serde(default, skip_serializing_if = "is_default")]
        more: bool,
    },
    Branches {
        branches: Vec<String>,
    },
    CheckoutBranches {
        /// The project has a GitHub remote, so [`FetchReq::PullRequests`]
        /// has something to read.
        #[serde(default, skip_serializing_if = "is_default")]
        github: bool,
        /// What a new branch starts from when a create names no base;
        /// none when that needs one, as on a detached HEAD.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        /// Those not fetched yet first, then the latest commit's first. A
        /// remote's branch is left out where a local one has its name.
        branches: Vec<CheckoutBranch>,
        /// The remotes that didn't answer; their branches are as last
        /// fetched.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unreachable: Vec<String>,
    },
    /// Answers [`FetchReq::MissingEnv`]: paths relative to the main
    /// checkout, those nearest its root first.
    MissingEnv {
        files: Vec<String>,
    },
    /// Answers [`FetchReq::GithubInbox`]: those the project's level counts,
    /// the new ones first.
    GithubInbox {
        items: Vec<GithubItem>,
    },
    /// Answers [`FetchReq::GithubReferences`]: the newest first, or as well
    /// as GitHub finds they match.
    GithubReferences {
        items: Vec<GithubReference>,
    },
    PullRequests {
        /// `owner/name`.
        repo: String,
        /// The remote that repository is; its own branches are
        /// `<remote>/<branch>`.
        remote: String,
        pulls: Vec<OpenPullRequest>,
    },
    Repos {
        repos: Vec<Repo>,
        /// The roots scanned, which are where a new project can be made
        /// by its name: each profile's roots and the project roots, with
        /// what each scan found.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        roots: Vec<RepoRoot>,
        /// What the user may mean to open or scan besides, offered rather
        /// than listed.
        #[serde(default, skip_serializing_if = "Suggestions::is_empty")]
        suggestions: Suggestions,
    },
    RootPreview {
        preview: RootPreview,
    },
    StartModels {
        /// Empty when they can't be known: the agent can't be started,
        /// or listed none.
        models: Vec<chasm_model::ModelOption>,
        /// The model the agent's settings start a session on, if they
        /// name one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    StartDefaults {
        defaults: Box<crate::StartDefaults>,
        /// The mode `agents.default_mode` starts it in, if it names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<chasm_model::AgentMode>,
    },
    RewindPreview {
        preview: RewindPreview,
    },
    SessionInfo {
        info: Box<crate::SessionInfo>,
    },
    Changes {
        changes: Changes,
    },
    ChangedFile {
        patch: FilePatch,
    },
    /// The lines from the one asked for on, as the file has them after;
    /// fewer than asked for when they are many or long.
    UnchangedLines {
        lines: Vec<String>,
    },
    /// One for each thread asked for, in their order.
    ThreadsPlaced {
        threads: Vec<PlacedThread>,
    },
    FilesMoved {
        /// Grows with each change chasmd saw in the worktree; it may grow
        /// without one, as when chasmd started watching it again.
        moved: u64,
    },
    FilesMovedEnded {},
    WorktreeHistory {
        history: Box<WorktreeHistory>,
    },
    GitState {
        state: Box<crate::GitState>,
        /// The count [`FetchBody::FilesMoved`] tells, from before the state
        /// was read: a wait past it misses nothing that changed since.
        /// None when the worktree can't be watched.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        moved: Option<u64>,
    },
    HostInfo {
        info: Box<crate::HostInfo>,
    },
    PopupOutput {
        text: String,
    },
    RunScript {},
    ConfigFile {
        path: String,
    },
    LaunchStatus {
        request_id: crate::LaunchRequestId,
        status: crate::LaunchStatus,
    },
    ActivitySince {
        rows: Vec<crate::RemoteActivity>,
        /// High-water cursor at the read snapshot, including any retention
        /// watermark. Consumers advance to the last processed row, not this
        /// value, unless `rows` is empty and `truncated` is true.
        seq: u64,
        /// True when retention pruned part of the interval after `after_seq`.
        truncated: bool,
    },
    BrowseDirectory {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        entries: Vec<crate::DirectoryEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<String>,
    },
    ProjectFolders {
        folders: Vec<String>,
    },
    /// In the order of the paths asked about.
    FileFacts {
        facts: Vec<FileFact>,
    },
    /// In the order of the hashes asked about; none for one that names no
    /// commit, or several.
    NamedCommits {
        commits: Vec<Option<HistoryCommit>>,
    },
    ValidateCheckout {
        result: crate::CheckoutValidation,
    },
    Transfer {
        body: Box<crate::TransferFetchBody>,
    },
}

/// The most paths one [`FetchReq::FileFacts`] asks about.
pub const MAX_FILE_FACTS: usize = 256;

/// The most hashes one [`FetchReq::NamedCommits`] asks about.
pub const MAX_NAMED_COMMITS: usize = 256;

/// What is at a path of chasmd's machine, for an app elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileFact {
    /// Nothing, in a project's folder.
    Missing {},
    /// The path is or leads outside the projects' folders, whatever is
    /// there.
    Outside {},
    File {
        bytes: u64,
        /// When it was last written, in milliseconds since 1970.
        modified_ms: i64,
    },
    Folder {},
    /// A pipe, socket or device.
    Other {},
}

/// Which changes of a worktree a review shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeScope {
    /// Everything since the worktree's base: the commits since it (the
    /// merge base with its target branch for a linked worktree) and every
    /// uncommitted change, untracked files git doesn't ignore included.
    Branch {},
    /// Every change since HEAD.
    Uncommitted {},
    /// One turn of `session`: from its files before `prompt` started the
    /// turn to before the next turn started, or to now for the latest.
    /// Anything that changed the files meanwhile counts, not only the
    /// agent.
    Turn {
        session: SessionId,
        prompt: ActionId,
    },
    /// The commits from `first` to `last`, a commit it is an ancestor of
    /// by first parents, or itself for one commit: from `first`'s first
    /// parent, or nothing for a root commit, to `last`. Commits of the base
    /// are shown the same way. Both are full hashes, so what it shows never
    /// changes.
    Commits { first: String, last: String },
    /// The commits from `first`, a full hash, to HEAD, and every
    /// uncommitted change. Unavailable once HEAD no longer has `first`.
    Since { first: String },
    /// Every change from the files of `commit`, a full hash, to the files
    /// now, whether or not HEAD has it. Unavailable once the repository no
    /// longer has it.
    From { commit: String },
    /// The files as they stand in a stopped rebase, resolved or in
    /// conflict, against the commits done so far: what the commit it
    /// stopped at comes to. Unavailable while no rebase is under way.
    Stopped {},
}

/// The files a [`ChangeScope`] changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    /// By path, at most [`MAX_CHANGED_FILES`].
    pub files: Vec<ChangedFile>,
    /// Files past [`MAX_CHANGED_FILES`], not listed.
    #[serde(default, skip_serializing_if = "is_default")]
    pub omitted: u32,
    /// The comparison ends at the files now, so it moves as they change.
    #[serde(default, skip_serializing_if = "is_default")]
    pub live: bool,
    /// Why the scope can't be compared, if it can't: `files` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The turns of the session asked for that started in the worktree
    /// with their files kept, the latest first. Left empty if they can't
    /// be read for a scope other than a turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<TurnSummary>,
    /// The turn asked for is no longer one of the session's, as a rewind
    /// discarded it: `files` is empty, `turns` lists those left.
    #[serde(default, skip_serializing_if = "is_default")]
    pub turn_gone: bool,
    /// The commit or tree the comparison starts from, as git names it;
    /// `None` when not read with the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The commit or tree it ends at; `None` when it ends at the files
    /// now (`live`) or wasn't read with the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Another agent was working in the same checkout at some point during
    /// this turn, so git cannot attribute the diff to this agent alone.
    #[serde(default, skip_serializing_if = "is_default")]
    pub shared: bool,
    /// For `ChangeScope::Turn`, true only when the comparison ends at this
    /// turn's own verified end-of-turn snapshot (not a fallback to the next
    /// prompt's checkpoint or live files).
    #[serde(default, skip_serializing_if = "is_default")]
    pub end_snapshot: bool,
}

/// The files a [`Changes`] lists at most.
pub const MAX_CHANGED_FILES: usize = 5000;

/// A file a [`ChangeScope`] changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// Its path at the end, or for a deleted file at the start, relative
    /// to the worktree.
    pub path: String,
    /// Its path at the start, for a rename or copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// git's status letter: `A`, `C`, `D`, `M`, `R`, `T`. A file that
    /// became a directory, or the reverse, is `T`.
    pub status: char,
    /// Lines added and deleted, without changes to whitespace alone when
    /// asked to ignore them; `None` for a binary file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u64, u64)>,
    /// Asked to ignore whitespace, its lines changed only in whitespace:
    /// `lines` is none added or deleted, and its patch is
    /// [`FilePatch::Unchanged`]. Never set for a file whose only change is
    /// its mode or path.
    #[serde(default, skip_serializing_if = "is_default")]
    pub whitespace_only: bool,
}

/// A turn a [`ChangeScope::Turn`] can show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSummary {
    /// The prompt that started it.
    pub prompt: ActionId,
    /// The prompt's title.
    pub title: String,
    pub at_ms: i64,
}

/// One file's changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilePatch {
    Hunks {
        hunks: Vec<Hunk>,
        /// Per hunk, the line it is in as git names it, such as a
        /// function's first; empty for one in none, and no lines at all
        /// where no hunk has one.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        within: Vec<String>,
        /// Lines past what a patch keeps were cut off.
        #[serde(default, skip_serializing_if = "is_default")]
        truncated: bool,
        /// The versions compared, to ask for the lines between the hunks
        /// ([`FetchReq::UnchangedLines`]); `None` when there are none to
        /// ask for, as in a file only one side has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ends: Option<PatchEnds>,
        /// The contents compared.
        #[serde(default, skip_serializing_if = "PatchIds::is_empty")]
        ids: PatchIds,
    },
    Binary {},
    /// Too large to show.
    TooLarge {},
    /// The content is the same: only the mode or the path changed.
    Unchanged {},
}

/// git's full ids of the content of a file before and after; none for a side
/// the file isn't on, nor for either where they can't be told.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchIds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

impl PatchIds {
    fn is_empty(&self) -> bool {
        self.old.is_none() && self.new.is_none()
    }
}

/// The two versions of a file its patch compares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchEnds {
    /// git's full ids of the content before and after.
    pub old: String,
    pub new: String,
    /// Unchanged lines after the last hunk; none if they can't be told.
    #[serde(default, skip_serializing_if = "is_default")]
    pub after: u32,
}

/// What deleting a past session would do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryDeletion {
    /// The files and directories that would move to the Trash: the
    /// session's transcripts and what its harness keeps of it beside them.
    pub paths: Vec<String>,
    /// Archived chasm sessions that ran it, which would be deleted with it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub archived: u32,
    /// Why it can't be deleted now, if it can't: the deletion would be
    /// refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// What a rewind to a prompt would do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindPreview {
    /// The prompts that leave the timeline, the target first.
    pub prompts: u32,
    /// Why the agent can't continue from there, if it can't: the rewind
    /// would be refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// What restoring the files would do.
    pub files: RewindFiles,
    /// Background tasks of the session's run, which stopping it ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<String>,
    /// The agent starts a new session of its own, which has none of the
    /// conversation kept: its next prompt carries that, as context.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context: bool,
    /// The prompt joined a turn already running: the agent goes back to
    /// before that turn, and its next prompt carries the turn up to the
    /// prompt, as context.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub joined_turn: bool,
}

/// Whether a rewind can restore the files, and what it would change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RewindFiles {
    Available {
        /// The paths that would change, each with git's status letter of
        /// the change from now to then (`A`, `D`, `M`, `T`), at most
        /// [`MAX_REWIND_PATHS`]; `changed` counts them all.
        paths: Vec<(char, String)>,
        changed: u32,
        /// Commits made since; restoring files leaves them, and the branch,
        /// where they are.
        commits_since: u64,
        /// The other sessions in the worktree, whose edits are restored
        /// too, by title.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sharing: Vec<String>,
    },
    /// They can't be, for `reason`.
    Unavailable { reason: String },
}

/// The paths a [`RewindPreview`] lists at most.
pub const MAX_REWIND_PATHS: usize = 200;

/// A prompt of a session, as its chat lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSummary {
    pub id: ItemId,
    pub pos: TimelinePos,
    /// The start of the text a chat shows of it (of a browser note, the
    /// comment), leading whitespace skipped: at most
    /// [`PromptSummary::CHARS`] characters.
    pub text: String,
    pub at_ms: i64,
    /// When the turn's last reply before the next prompt started, if it
    /// has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_ms: Option<i64>,
    /// What it carried beside its text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<chasm_model::Attachment>,
    /// Whether the session can be rewound to before it: a complete prompt
    /// that chasm sent.
    #[serde(default, skip_serializing_if = "is_default")]
    pub rewindable: bool,
}

impl PromptSummary {
    pub const CHARS: usize = 400;
}

/// A branch to check out in a new worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutBranch {
    /// As a create takes it: `search`, or `origin/search` for a remote's.
    pub name: String,
    /// The remote it is on; none for a local branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Who wrote its latest commit; empty if it isn't fetched yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// When its latest commit was made; none if it isn't fetched yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
}

/// A pull request to pick for a new worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPullRequest {
    pub number: u64,
    /// The pull request's web URL, on its repository's host.
    pub url: String,
    pub title: String,
    /// The author's login; empty for a deleted account.
    pub author: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<crate::Checks>,
    /// The user's review is requested.
    #[serde(default, skip_serializing_if = "is_default")]
    pub review_requested: bool,
    /// The head branch's name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    /// The login owning the fork the head is in; empty when it is in the
    /// repository itself.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fork: String,
    /// The local branch that is its head. A branch that shares only its
    /// name isn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
}

impl OpenPullRequest {
    /// The local branch a new worktree of it gets, unless that is taken or
    /// a local branch tracks its head already.
    pub fn local_branch(&self) -> String {
        if self.fork.is_empty() || self.branch.is_empty() {
            self.branch.clone()
        } else {
            format!("pr-{}-{}", self.number, self.branch)
        }
    }
}

/// An open issue or pull request of a project's repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubItem {
    /// A pull request, else an issue.
    #[serde(default, skip_serializing_if = "is_default")]
    pub pr: bool,
    pub number: u64,
    /// Its web URL.
    pub url: String,
    pub title: String,
    /// The author's login; empty for a deleted account.
    pub author: String,
    pub created_ms: i64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<crate::Checks>,
    /// How it involves the user, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub involves: Option<Involves>,
    /// Not seen yet.
    #[serde(default, skip_serializing_if = "is_default")]
    pub new: bool,
}

/// An issue or pull request to refer to in a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubReference {
    /// A pull request, else an issue.
    #[serde(default, skip_serializing_if = "is_default")]
    pub pr: bool,
    pub number: u64,
    /// Its web URL.
    pub url: String,
    pub title: String,
    /// An issue is only open or closed.
    pub state: crate::PrState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<crate::Checks>,
}

/// How an issue or pull request involves the user; the first that applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Involves {
    /// Their review is requested.
    Review,
    Assigned,
    Mentioned,
}

/// A worktree as removing it would find it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInspection {
    /// Canonical, as git lists it.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The project's main worktree, which can't be removed.
    #[serde(default, skip_serializing_if = "is_default")]
    pub main: bool,
    /// Why git has it locked, if it does: a locked worktree isn't removed,
    /// unless removing it [`unlocks`](Self::unlocks) it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    /// Its checkout never finished: the files git didn't write are no
    /// change, and the `initializing` lock it left goes with it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub interrupted: bool,
    /// Tracked paths with staged or unstaged changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    /// Untracked paths git doesn't ignore; a directory ends in `/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untracked: Vec<String>,
    /// Ignored paths, which the snapshot doesn't keep, without those the
    /// user's `worktree.cleanup.disposable` names; a directory ends in `/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<String>,
    /// Paths with merge conflicts, which a snapshot can't keep: it isn't
    /// removed until they are resolved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicted: Vec<String>,
    /// Populated submodules with changes or untracked files of their own,
    /// which a snapshot can't keep, as it records only the commit each is
    /// at: it isn't removed until they are committed or discarded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submodules: Vec<String>,
    /// Git repositories inside it that nothing tracks as a submodule,
    /// whose files a snapshot can't keep: it isn't removed until they are
    /// moved out or added as submodules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested: Vec<String>,
    /// Paths of uncommitted changes a rebase set aside and never put back.
    /// The snapshot lacks them: they stay in the repository, where only
    /// this worktree leads to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_aside: Vec<String>,
    /// Commits on HEAD that no remote-tracking branch, tag or other local
    /// branch has, newest first; at most a few, of `unpushed_count`. With
    /// a branch, only deleting it loses them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpushed: Vec<UnpushedCommit>,
    #[serde(default)]
    pub unpushed_count: u64,
    pub upstream: WorktreeUpstream,
    /// Where its branch's commits are published; none on a detached HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<MergeEvidence>,
    /// chasm's agents in it that removing it archives, and what each is
    /// doing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<WorktreeAgent>,
    /// chasm's open terminals of it, which removing it closes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<WorktreeTerminal>,
    /// Processes of this user working inside it that aren't of its agents
    /// or terminals, which removing it leaves running: a removal with any
    /// needs `allow_processes`. One per tree: a process whose ancestor is
    /// listed counts in that ancestor's `children`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<WorktreeProcess>,
    /// Some process couldn't be read.
    #[serde(default, skip_serializing_if = "is_default")]
    pub processes_incomplete: bool,
    /// Opaque; passed back in `RemoveWorktree`. None while it has merge
    /// conflicts or dirty submodules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// What keeps it from being removed, or removed without a look.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<Hold>,
    /// When anything last happened in it; none if nothing tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_ms: Option<i64>,
}

/// What keeps a worktree from being removed by cleanup, or removed
/// without a look. One evaluator in chasmd finds them, for the sheets, the
/// CLI and the removal itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hold {
    /// Changed or untracked files.
    Changes {
        changed: u32,
        untracked: u32,
    },
    Conflicts {
        count: u32,
    },
    /// Files with changes a rebase set aside and never put back.
    SetAside {
        files: u32,
    },
    /// Commits only it has, with no merge evidence.
    Unpushed {
        count: u64,
    },
    /// No commit on HEAD: it couldn't be snapshotted.
    NoCommit {},
    Locked {
        reason: String,
    },
    /// An agent mid-turn, waiting on a request, or with background tasks.
    AgentBusy {
        agents: u32,
    },
    /// Prompts queued for its agents, which removing it drops.
    Queued {
        prompts: u32,
    },
    /// chasm terminals running something besides their shell.
    TerminalRunning {
        commands: Vec<String>,
    },
    /// Processes chasm didn't start working in it.
    Processes {
        count: u32,
    },
    /// Some process couldn't be read.
    ScanIncomplete {},
    /// A worktree operation, rewind or undo holds it.
    Operation {},
    /// Ignored files besides the disposable ones, which a snapshot doesn't
    /// keep.
    IgnoredFiles {
        paths: Vec<String>,
    },
    /// Something happened in it in the last hour.
    RecentActivity {
        at_ms: i64,
    },
    /// An agent's output the user hasn't seen.
    Unseen {
        agents: u32,
    },
}

/// How strongly a [`Hold`] holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HoldSeverity {
    /// Removal by cleanup is refused.
    Hard,
    /// Shown; cleanup may remove it once the user saw it.
    Soft,
}

impl Hold {
    pub fn severity(&self) -> HoldSeverity {
        match self {
            Hold::IgnoredFiles { .. } | Hold::RecentActivity { .. } | Hold::Unseen { .. } => {
                HoldSeverity::Soft
            }
            _ => HoldSeverity::Hard,
        }
    }

    pub fn is_hard(&self) -> bool {
        self.severity() == HoldSeverity::Hard
    }

    /// What it says: "3 changed files", "an agent is at work".
    pub fn label(&self) -> String {
        fn n(count: u64, one: &str, many: &str) -> String {
            match count {
                1 => format!("1 {one}"),
                n => format!("{n} {many}"),
            }
        }
        match self {
            Hold::Changes { changed, untracked } => {
                let mut parts = Vec::new();
                if *changed > 0 {
                    parts.push(n(*changed as u64, "changed file", "changed files"));
                }
                if *untracked > 0 {
                    parts.push(n(*untracked as u64, "untracked file", "untracked files"));
                }
                parts.join(", ")
            }
            Hold::Conflicts { count } => n(*count as u64, "merge conflict", "merge conflicts"),
            Hold::SetAside { files } => {
                n(*files as u64, "file", "files") + " set aside by a rebase"
            }
            Hold::Unpushed { count } => n(*count, "unpushed commit", "unpushed commits"),
            Hold::NoCommit {} => "no commit yet".into(),
            Hold::Locked { reason } if reason.is_empty() => "locked".into(),
            Hold::Locked { reason } => format!("locked: {reason}"),
            Hold::AgentBusy { agents: 1 } => "an agent is at work".into(),
            Hold::AgentBusy { agents } => format!("{agents} agents are at work"),
            Hold::Queued { prompts } => n(*prompts as u64, "queued prompt", "queued prompts"),
            Hold::TerminalRunning { commands } => match commands.as_slice() {
                [one] => format!("{one} runs in a terminal"),
                _ => format!("{} run in its terminals", commands.join(", ")),
            },
            Hold::Processes { count } => {
                n(*count as u64, "process", "processes") + " chasm didn't start"
            }
            Hold::ScanIncomplete {} => "some processes couldn't be checked".into(),
            Hold::Operation {} => "an operation is running on it".into(),
            Hold::IgnoredFiles { paths } => {
                n(paths.len() as u64, "ignored file", "ignored files") + " deleted permanently"
            }
            Hold::RecentActivity { .. } => "active in the last hour".into(),
            Hold::Unseen { agents: 1 } => "unread agent output".into(),
            Hold::Unseen { agents } => format!("unread output of {agents} agents"),
        }
    }
}

/// Why cleanup lists a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CleanupReason {
    /// Its HEAD is, or is in, the head of its merged pull request.
    PrMerged,
    /// HEAD is in the base branch and nothing happened for a day.
    NothingBeyondBase,
    PrClosed,
    /// Its upstream branch is gone, with no pull request evidence.
    RemoteGone,
    /// Nothing happened in it for `worktree.cleanup.idle_after`.
    Idle,
}

/// What a worktree's checkout takes on disk: allocated blocks on its file
/// system, symlinks not followed. About: separate checkouts' hard links
/// and clones of one file are each counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSize {
    pub bytes: u64,
    /// The walk stopped at its budget, or couldn't read part of the
    /// checkout: there is more than `bytes`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Top-level symlinks resolving outside the checkout. Removing it
    /// deletes the links and frees none of this.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<LinkedFolder>,
}

/// A worktree's branch against its base, as its log reads it. What git
/// couldn't read is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeLog {
    /// The branch it merges into, or the short hash of the commit it
    /// started from, as in its index row; none for the main worktree or a
    /// detached HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Commits it has that its base lacks, and the base has that it lacks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<u64>,
    /// Its branch has pointed at more than one commit since it was made:
    /// with nothing beyond its base, its commits landed there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    /// Tracked files changed or in conflict, and untracked files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untracked: Option<u32>,
    /// Its own commits, newest first, up to the limit asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<LogCommit>,
    /// HEAD's commit; none without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<LogCommit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogCommit {
    pub oid: String,
    pub subject: String,
    pub committed_ms: i64,
}

/// Commits of its own a [`WorktreeHistory`] lists at most, and those left
/// to do in a rebase.
pub const MAX_HISTORY_COMMITS: usize = 500;
/// New commits of the base a [`WorktreeHistory`] lists at most.
pub const MAX_BASE_COMMITS: usize = 100;
/// Commits before its own a [`WorktreeHistory`] lists at most.
pub const MAX_EARLIER_COMMITS: usize = 30;
/// Files in conflict a [`WorktreeHistory`] lists at most.
pub const MAX_CONFLICTS: usize = 200;

/// A worktree's commits against its base. Every list is newest first, and
/// commits follow first parents: a merge commit stands for all it brought
/// in, so any run of `commits` is a [`ChangeScope::Commits`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeHistory {
    /// HEAD's commit; none on a branch without one yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The branch checked out, or being rebased; none on a detached HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// None for the main checkout, and for a branch that is its own base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<HistoryBase>,
    /// The commits HEAD has beyond the base, at most
    /// [`MAX_HISTORY_COMMITS`]; none without a base.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<HistoryCommit>,
    /// How many there are, listed or not.
    #[serde(default, skip_serializing_if = "is_default")]
    pub total: u32,
    /// The commits before those, from where HEAD left the base, or from
    /// HEAD without a base; at most [`MAX_EARLIER_COMMITS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<HistoryCommit>,
    /// There are more before them.
    #[serde(default, skip_serializing_if = "is_default")]
    pub earlier_more: bool,
    /// What [`ChangeScope::Branch`] comes to. This and `uncommitted` are
    /// absent when they couldn't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub everything: Option<crate::DiffStat>,
    /// What [`ChangeScope::Uncommitted`] comes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<crate::DiffStat>,
    /// The latest turn of the session asked for; none if it had none, or
    /// has it in another worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<LastTurn>,
    /// The turns [`HistoryCommit::turn`] points into.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<HistoryTurn>,
    /// Where the branch is pushed; none if it isn't anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<HistoryRemote>,
    /// The rebase under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebase: Option<StoppedRebase>,
}

/// What a worktree's commits are counted from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryBase {
    /// The branch it merges into; for a detached HEAD the main checkout's,
    /// or that one's short hash if it is detached too. The short hash of the
    /// commit it started from, if that is neither a branch nor part of main:
    /// `tip` is that commit then, and nothing is ever new on it.
    pub name: String,
    /// The base's commit now; none while it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip: Option<String>,
    /// The latest commit both have; none if they share none, or it is
    /// beyond a shallow clone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<String>,
    /// The commits it has that HEAD lacks, at most [`MAX_BASE_COMMITS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new: Vec<HistoryCommit>,
    /// How many there are, listed or not.
    #[serde(default, skip_serializing_if = "is_default")]
    pub new_total: u32,
    /// The files that would conflict if HEAD and the base were merged now,
    /// by path, at most [`MAX_CONFLICTS`]; uncommitted changes don't
    /// count. A rebase, which goes commit by commit, may still stop where
    /// this has none. `None` when git can't tell, as before Git 2.38.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicts: Option<Vec<String>>,
    /// How many there are, listed or not.
    #[serde(default, skip_serializing_if = "is_default")]
    pub conflicts_total: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryCommit {
    pub oid: String,
    /// None for a root commit; two or more for a merge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<String>,
    pub subject: String,
    /// The message below the subject.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    /// The body was cut short.
    #[serde(default, skip_serializing_if = "is_default")]
    pub body_cut: bool,
    pub author: String,
    /// When it was first made, which a rebase or an amend keeps.
    pub authored_ms: i64,
    pub committed_ms: i64,
    /// The turn it was made in, an index into [`WorktreeHistory::turns`];
    /// none if it was made outside any, or that can't be told. Not told of
    /// the base's commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
    /// [`WorktreeHistory::remote`] has it. Not told of the base's commits.
    #[serde(default, skip_serializing_if = "is_default")]
    pub pushed: bool,
    /// Its parents are beyond a shallow clone, so its changes can't be
    /// shown.
    #[serde(default, skip_serializing_if = "is_default")]
    pub cut_off: bool,
}

/// A prompt a commit was made in the turn of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryTurn {
    pub session: SessionId,
    pub prompt: ActionId,
    /// The prompt's title.
    pub title: String,
    pub agent: Harness,
    pub at_ms: i64,
}

/// A session's latest turn, as [`ChangeScope::Turn`] shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastTurn {
    pub prompt: ActionId,
    pub title: String,
    pub at_ms: i64,
    /// What it changed; no files if nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<crate::DiffStat>,
    /// Why that can't be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// The remote branch a branch is pushed to, as last fetched or pushed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRemote {
    /// The remote, such as `origin`.
    pub remote: String,
    /// The branch there.
    pub branch: String,
    /// Its commit, which a push replacing it must name.
    pub commit: String,
    /// Commits HEAD has that it lacks, and it has that HEAD lacks.
    #[serde(default, skip_serializing_if = "is_default")]
    pub ahead: u32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub behind: u32,
    /// HEAD lacks commits of it that the branch had, as they were amended,
    /// rebased or dropped: pushing would replace them. Not set when they
    /// came from elsewhere.
    #[serde(default, skip_serializing_if = "is_default")]
    pub rewritten: bool,
}

/// A rebase that stopped, or is running this moment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoppedRebase {
    /// The commit it goes onto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onto: Option<String>,
    /// The branch's commit before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The commit it stopped at, as it was; none where it stopped between
    /// commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<HistoryCommit>,
    /// `commit` is done and HEAD: it stopped there to have it edited.
    #[serde(default, skip_serializing_if = "is_default")]
    pub applied: bool,
    /// Commits done before `commit`, and left to do after it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub done: u32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub left: u32,
    /// Those left, as they were, at most [`MAX_HISTORY_COMMITS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todo: Vec<HistoryCommit>,
    /// The files git still counts in conflict, by path, at most
    /// [`MAX_CONFLICTS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<ConflictedFile>,
    /// How many there are, listed or not.
    #[serde(default, skip_serializing_if = "is_default")]
    pub conflicts_total: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictedFile {
    pub path: String,
    /// Its text still has conflict markers. Without them it may have been
    /// resolved and not added yet, or be one git can't mark, such as a
    /// file one side deleted.
    #[serde(default, skip_serializing_if = "is_default")]
    pub markers: bool,
    /// It needs nothing more for the rebase to go on: its markers are gone,
    /// or it was added.
    #[serde(default, skip_serializing_if = "is_default")]
    pub resolved: bool,
}

/// Where top-level symlinks of a checkout resolve outside it, measured
/// once; never git's own directory or the checkout again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedFolder {
    /// The links' names in the checkout.
    pub links: Vec<String>,
    /// Where they resolve to.
    pub target: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// A worktree cleanup lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupCandidate {
    pub worktree: WorktreeRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Best first; none for a worktree listed only under "Other
    /// worktrees".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<CleanupReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<MergeEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_ms: Option<i64>,
    /// Commits only it has; counted only without merge evidence.
    #[serde(default)]
    pub unpushed_count: u64,
    /// chasm's live agents in it, which removing it archives.
    #[serde(default)]
    pub agents: u32,
    /// chasm's open terminals of it, which removing it closes.
    #[serde(default)]
    pub terminals: u32,
    /// What the light pass found holding it; none if it wasn't checked,
    /// as for a worktree without a reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds: Option<Vec<Hold>>,
}

impl CleanupCandidate {
    /// Selected when the sheet opens: its PR merged, nothing found holding
    /// it, and no ignored file it would delete. Only a guess until a full
    /// inspection, which may find more.
    pub fn preselect(&self) -> bool {
        self.reasons.contains(&CleanupReason::PrMerged)
            && self.holds.as_ref().is_some_and(|holds| {
                !holds
                    .iter()
                    .any(|h| h.is_hard() || matches!(h, Hold::IgnoredFiles { .. }))
            })
    }

    /// Listed under "Held": a hard hold was found.
    pub fn held(&self) -> bool {
        self.holds.iter().flatten().any(Hold::is_hard)
    }
}

impl WorktreeInspection {
    /// Whether removing it takes off its lock: the one a checkout that
    /// never finished left.
    pub fn unlocks(&self) -> bool {
        self.interrupted && self.locked.as_deref() == Some("initializing")
    }

    /// How many commits only this worktree keeps that removing it, and
    /// with `delete_branch` its branch, loses: none while its branch is
    /// kept, or once they are in a merged pull request or a base branch.
    pub fn commits_lost(&self, delete_branch: bool) -> u64 {
        match (self.branch.is_none() || delete_branch) && self.published().is_none() {
            true => self.unpushed_count,
            false => 0,
        }
    }

    /// Where its commits are, if merge evidence says they are published:
    /// "in merged PR #482", "in origin/main".
    pub fn published(&self) -> Option<String> {
        let merge = self.merge.as_ref()?;
        match (
            merge.merged_at_head(),
            merge.in_base,
            &merge.pr,
            &merge.base_ref,
        ) {
            (true, _, Some(pr), _) => Some(format!("in merged PR #{}", pr.number)),
            (_, Some(true), _, Some(base)) => Some(format!("in {base}")),
            _ => None,
        }
    }

    /// Why no commit is lost, given none is: said after "no local
    /// changes, and".
    pub fn commits_kept(&self) -> String {
        match (&self.branch, self.published()) {
            (_, Some(at)) if self.unpushed_count > 0 => format!("{} {at}", self.commits()),
            (Some(branch), _) if self.unpushed_count > 0 => format!("{branch} keeps its commits"),
            _ => "no commit exists only here".into(),
        }
    }

    /// Its commits that no other branch or remote has, counted: "its
    /// commit is", "its 3 commits are".
    fn commits(&self) -> String {
        match self.unpushed_count {
            1 => "its commit is".into(),
            n => format!("its {n} commits are"),
        }
    }

    /// What is said of its published commits while something else is
    /// lost: "3 commits, in merged PR #482"; none if none are.
    pub fn commits_published(&self) -> Option<String> {
        let at = self.published().filter(|_| self.unpushed_count > 0)?;
        let n = self.unpushed_count;
        Some(format!("{n} commit{}, {at}", if n == 1 { "" } else { "s" }))
    }
}

/// Whether a worktree's commits are published, so removing it loses
/// none: read from its branch's pull request, as last looked up, and its
/// remote's refs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeEvidence {
    /// The pull request its branch's lookup last answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<crate::PullRequest>,
    /// How HEAD stands to `pr`'s head once merged; none if unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_head: Option<PrHead>,
    /// The remote-tracking ref `in_base` checked, short: `pr`'s base,
    /// else the remote's default branch, such as `origin/main`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Whether HEAD is in `base_ref`; none if that is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_base: Option<bool>,
}

impl MergeEvidence {
    fn merged(&self) -> bool {
        self.pr
            .as_ref()
            .is_some_and(|pr| pr.state == crate::PrState::Merged)
    }

    /// Its pull request is merged, and its head is HEAD or contains it.
    pub fn merged_at_head(&self) -> bool {
        self.merged() && matches!(self.pr_head, Some(PrHead::At {} | PrHead::Below {}))
    }

    /// HEAD's commits are published: in its merged pull request's head, or
    /// in the base branch.
    pub fn published(&self) -> bool {
        self.merged_at_head() || self.in_base == Some(true)
    }

    /// Its pull request is merged, but HEAD isn't in its head: not proof.
    pub fn merged_differs(&self) -> bool {
        self.merged() && self.pr_head == Some(PrHead::Differs {})
    }

    pub fn pr_closed(&self) -> bool {
        self.pr
            .as_ref()
            .is_some_and(|pr| pr.state == crate::PrState::Closed)
    }
}

/// How HEAD stands to a pull request's head commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrHead {
    /// HEAD is its head.
    At {},
    /// Its head contains HEAD under a merge, as GitHub's "Update branch"
    /// makes.
    Below {},
    /// HEAD is neither, or its head isn't here to compare with.
    Differs {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnpushedCommit {
    pub oid: String,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeUpstream {
    /// HEAD is detached.
    Detached {},
    /// The branch tracks nothing.
    None {},
    /// The branch tracks `name`, which is gone.
    Gone { name: String },
    Tracking {
        name: String,
        ahead: u64,
        behind: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeProcess {
    pub pid: i32,
    /// Microseconds since the epoch; with `pid`, what `StopProcesses`
    /// takes.
    pub start_us: u64,
    /// The name it was run by, or for a tmux pane's shell `tmux window
    /// NAME`.
    pub name: String,
    pub cwd: String,
    /// How many of the processes working inside it descend from it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub children: u32,
    /// Not to be stopped from here, as `StopProcesses` refuses: one of
    /// this channel's own, such as its chasmd or a shim, or tmux, whose
    /// server holds sessions working elsewhere too.
    #[serde(default, skip_serializing_if = "is_default")]
    pub kept: bool,
}

/// A chasm agent whose directory is in a worktree being inspected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeAgent {
    pub session: SessionId,
    pub state: WorktreeAgentState,
    /// Its background tasks still running, by description.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<String>,
    /// Prompts queued for it, which removing it drops.
    #[serde(default, skip_serializing_if = "is_default")]
    pub queued: u32,
    /// Its latest turn has output the user hasn't seen.
    #[serde(default, skip_serializing_if = "is_default")]
    pub unseen: bool,
    /// Its chat is an automation's run, which outlives the worktree: removing
    /// that stops its agent and archives nothing.
    #[serde(default, skip_serializing_if = "is_default")]
    pub keeps_chat: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeAgentState {
    /// No turn runs, and nothing waits on the user.
    Idle {},
    /// A turn runs.
    Working {},
    /// A request waits for the user.
    Waiting {},
}

/// An open chasm terminal of a worktree being inspected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeTerminal {
    pub terminal: TerminalId,
    /// What its run has running besides shells waiting at a prompt,
    /// wherever it works, by process name; empty for an idle shell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub running: Vec<String>,
}

/// A snapshot of a removed worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedWorktree {
    /// Its ref, which `RestoreWorktree` takes.
    pub snapshot: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub removed_ms: i64,
    /// Why it was removed, if its snapshot says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RemovalReason>,
    /// The pull request its removal went by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
    /// It had no uncommitted changes, and the base branch has each of its
    /// commits or the same change. `false` too when not asked, or when
    /// that can't be told.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub landed: bool,
}

/// Why a worktree was removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemovalReason {
    /// By the user, who decided on it by itself.
    Manual,
    /// By cleanup.
    Cleanup,
    /// As its pull request merged.
    Merged,
}

impl RemovalReason {
    /// The reason a snapshot's `Chasm-Reason` trailer names.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "manual" => Some(RemovalReason::Manual),
            "cleanup" => Some(RemovalReason::Cleanup),
            "merged" => Some(RemovalReason::Merged),
            _ => None,
        }
    }
}

/// A repository the user may open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repo {
    /// Its main worktree, symlinks resolved.
    pub path: String,
    /// Its project's name, else its directory's.
    pub name: String,
    /// A git repository, or a folder project: Home, or one registered
    /// outside every repository.
    #[serde(default, skip_serializing_if = "crate::ProjectKind::is_git")]
    pub kind: crate::ProjectKind,
    /// Its project, if it is registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// The project root it is directly under, as configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// The latest harness session in it or its worktrees, if the history
    /// has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<RepoUse>,
    /// The profile a session started in it runs in, with profiles
    /// configured: `None` when one is to be chosen for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// A directory whose repositories are listed, and new projects are made
/// in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRoot {
    /// As configured, `~` expanded.
    pub path: String,
    /// The profile a project made in it is in, with profiles configured:
    /// `None` when its roots don't decide one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The profile whose `roots` name it; `None` for one of the
    /// `project_roots`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of_profile: Option<String>,
    pub status: RootStatus,
}

/// What scanning a root found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RootStatus {
    /// `count` git repositories directly inside it.
    Scanned {
        count: usize,
    },
    Missing {},
    Unreadable {
        message: String,
    },
}

/// What the user may mean to open or scan, found outside every root.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestions {
    /// Every other repository the harnesses' history ran sessions in, the
    /// most recent first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<Repo>,
    /// Directories with repositories directly inside them, offered as
    /// project roots while none is configured and nothing but Home is
    /// listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<SuggestedRoot>,
}

impl Suggestions {
    pub fn is_empty(&self) -> bool {
        self.repos.is_empty() && self.roots.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedRoot {
    /// Absolute.
    pub path: String,
    /// The names of the repositories directly inside it, by name.
    pub repos: Vec<String>,
}

/// What a directory would give as a project root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RootPreview {
    /// The names of the git repositories directly inside it, by name;
    /// none for a folder that has none yet.
    Found {
        repos: Vec<String>,
    },
    /// One of the project roots already.
    Already {},
    Missing {},
    Unreadable {
        message: String,
    },
    /// The home directory, too broad to scan.
    Home {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoUse {
    pub harness: Harness,
    /// When it was last active, in Unix milliseconds.
    pub at_ms: i64,
}

/// How many items of each kind a past session holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryCounts {
    pub prompts: u32,
    pub replies: u32,
    pub tool_calls: u32,
}

/// One past session a search found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryHit {
    pub harness: Harness,
    /// The harness's own ID of the session.
    pub native_id: String,
    /// The Chasm session's displayed title, falling back to the title the
    /// harness gave it or its first prompt. Empty when none is available.
    pub title: String,
    /// Byte ranges of `title` the query matches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub title_matches: Vec<(u32, u32)>,
    /// Where it ran, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// When it was last active, in Unix milliseconds.
    pub last_ms: i64,
    /// The newest message that matched, when one did rather than only the
    /// title or directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<HistorySnippet>,
    /// The words of the query it holds nowhere, as typed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// The chasm session that runs it, if one does: continuing it means
    /// showing that session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// The archived chasm session that ran it, when no unarchived one does:
    /// continuing it means restoring that session, which shows the
    /// conversation as it was, not starting another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<SessionId>,
    /// The transcript it was indexed from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// The profile whose session it is, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// What it holds; absent when the daemon doesn't count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<HistoryCounts>,
    /// The command that continues it in a terminal, as one `sh -c`
    /// argument, for copying. chasm continues it in a session of its own
    /// ([`Action::NewSession`] with `resume`).
    ///
    /// [`Action::NewSession`]: crate::Action::NewSession
    pub resume_command: String,
    /// Why it can't be forked into a chasm session ([`Action::NewSession`]
    /// with `fork`), such as its harness not being installed; `None` when
    /// it can.
    ///
    /// [`Action::NewSession`]: crate::Action::NewSession
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_fork: Option<String>,
}

/// The order of a [`FetchReq::BrowseHistory`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryOrder {
    /// Most recently active first.
    #[default]
    Newest,
    /// Best match first; without a query, as `Newest`.
    Best,
}

impl HistoryOrder {
    fn is_newest(&self) -> bool {
        *self == Self::Newest
    }
}

/// Which past sessions a [`FetchReq::BrowseHistory`] lists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    /// Last active at or after this time, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<i64>,
    /// Last active before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<i64>,
    /// Where they ran; none lists sessions wherever they ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<HistoryScope>,
    /// A worktree's directory: sessions that ran outside `scope` with a
    /// prompt or reply that mentions it are listed too, after every one
    /// inside. Without a scope it adds none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<String>,
    /// Sessions other tools started, which `history.hidden_sources` names,
    /// are listed too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Only the sessions an archived chasm session ran and no unarchived
    /// one does: those listed with [`HistoryHit::archived`].
    #[serde(default, skip_serializing_if = "is_default")]
    pub archived: bool,
    /// Only this profile's sessions; `None` lists every configured
    /// profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl HistoryFilter {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Which directories' sessions are listed. A session belongs to the
/// deepest root that is its directory or contains it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryScope {
    /// Roots whose sessions are listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    /// Roots whose sessions aren't, though a root above them is listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Of those roots, the ones that hold only their own directory, not
    /// those under it: folder projects' folders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exact: Vec<String>,
    /// Sessions under no root, and those with no known directory, are
    /// listed.
    #[serde(default, skip_serializing_if = "is_default")]
    pub others: bool,
}

/// Where a page of [`FetchReq::BrowseHistory`] ended. Opaque.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryCursor {
    pub last_ms: i64,
    pub id: i64,
    /// It is among the sessions listed for [`HistoryFilter::mentions`].
    #[serde(default, skip_serializing_if = "is_default")]
    pub mentioning: bool,
    /// What it scored, in a listing by [`HistoryOrder::Best`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<i64>,
}

/// One indexed prompt, reply, tool call or context notice of a past
/// session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryMessage {
    /// Its place in the session: later messages have greater IDs.
    pub id: i64,
    /// The user's prompt, not the assistant's reply.
    #[serde(default, skip_serializing_if = "is_default")]
    pub user: bool,
    pub at_ms: i64,
    /// At most 32 KiB of it; empty for a tool call.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// A tool the assistant called, in place of text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<HistoryTool>,
    /// A change to the agent's context, a compaction or a reset, or the
    /// session's move to another worktree, in place of text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<chasm_model::Notice>,
}

/// A tool call of a past session, as indexed: its input holds only the
/// start of each value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryTool {
    pub tool: ToolKind,
    /// The harness's name of the tool.
    pub name: String,
    pub input: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySnippet {
    /// The user's prompt, not the assistant's reply.
    #[serde(default, skip_serializing_if = "is_default")]
    pub user: bool,
    /// One line around the first match.
    pub text: String,
    /// Byte ranges of `text` the query matches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<(u32, u32)>,
    /// The message it is of, as [`HistoryMessage::id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<i64>,
    /// What the query matches in the whole message, as written there, for
    /// a find of exact text: the most telling first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub find: Vec<String>,
}

/// A bounded, read-only glance at a session, for a hover: the latest user
/// prompt and assistant text of its main scope, found within a bounded
/// backwards search, and what currently blocks or failed it. A field is
/// absent when there is nothing to show or it lies beyond the search.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekPreview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Excerpt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<Excerpt>,
    /// One line: the oldest open request, or why the session failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The plain-text start of a message, cut to a few lines and bytes at a
/// character boundary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excerpt {
    pub text: String,
    /// The message goes on past `text`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub truncated: bool,
    /// When the message was first observed, in Unix milliseconds.
    pub at_ms: i64,
    /// Who sent a prompt the user didn't, whose `text` keeps the header
    /// that says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Box<chasm_model::PromptSource>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FetchError {
    NotFound {},
    /// A later request of the same kind on the connection replaced it.
    Superseded {},
    /// This daemon does not implement the requested fetch.
    Unsupported {},
    /// A request parameter was invalid or out of range.
    InvalidInput {
        message: String,
    },
    Internal {
        message: String,
    },
}
