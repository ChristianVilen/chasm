//! The global actor: owns the `Index` and `Workspace` topics, welcomes
//! connections and broadcasts connection-wide messages.
//!
//! Index rows are whole records, published only when they differ from what
//! was published last. Session rows combine the `sessions` table with the
//! [`SessionFacts`] each session actor reports when they change, including
//! coalesced activity; sessions without a running actor start from
//! their cache checkpoint. A discarded session's row is dropped on
//! [`GlobalMsg::Discarded`], which goes before the discarding action's
//! `Ack`.
//!
//! Attention edges compare each session's causes in force with those last
//! published, whenever its row is computed, and go out after the row
//! update: `AttentionCleared` for a cause that went, `AttentionRaised` for
//! one new since chasmd started that arose, in evidence time, after the
//! startup scan finished. What the scan, recovery replay, catching up or a
//! rebuilt cache finds arose before, so it seeds the baseline silently;
//! snapshots and reconnects carry no edges. The actor wakes when a cause
//! lapses, so a rate limit clears at its reset time.
//!
//! A snoozed or archived session's row shows no attention and raises no
//! edges: what it showed clears when it is set aside, and what comes into
//! force meanwhile is known, so waking or restoring raises nothing old.
//! A side chat's row never shows attention, nor raises edges. The actor ends a
//! snooze ([`crate::disposition`]) at its deadline, also one that passed
//! while chasmd was down, and when a session actor reports an urgent cause
//! that wasn't open when it began, which is then raised. Facts from a
//! checkpoint short of its run's end, and those of a session being caught
//! up, wake nothing until recovery or catching up makes them whole; what
//! wakes a snooze then arose before chasmd started, and isn't raised.
//!
//! Project rows come from the `projects` table and
//! their worktrees from git, read on the catalog thread, never here.
//!
//! The open terminals' rows are folded and published by `terminals`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use chasm_history::index::INDEX_FILE;
use chasm_model::{
    ActionId, AgentMode, ApprovalMode, Harness, InstanceId, LiveState, RunSeq, SessionId,
    TerminalId,
};
use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{
    AppConfig, DaemonPhase, DaemonRow, DiffStat, HarnessRow, HarnessUsage, Key, Op, Preset,
    ProfileRow, ProjectId, ProjectKind, ProjectRow, PullRequest, Row, RunStop, ServerMsg,
    SessionStatus, SessionSummary, StartDefaults, SubId, TerminalRow, Topic, TopicSnapshot,
    WorktreeMergeRow, WorktreeOpRow, WorktreeRef, WorktreeRow,
};
use rusqlite::{Connection, OptionalExtension};

use self::agent_titles::AgentTitles;
use self::attention::Attention;
use self::terminals::Terminals;
use super::SessionFacts;
use super::out::{Conn, ConnId};
use crate::ctl::RunState;
use crate::outbox::IntentId;
use crate::projector::Projector;
use crate::source::parse_run;
use crate::{Shared, cache, disposition, now_ms, seal};

mod agent_titles;
mod attention;
pub(crate) mod terminals;

pub use self::terminals::MetaInbox;

/// Columns `mode` and `effort` of `sessions`, each while its current run
/// hasn't been given it: once given, the agent's own report says what is
/// in force, and it may have left it since.
fn pending_choices_sql() -> String {
    let given = |setting: &str| {
        IntentId::setting_sql(
            setting,
            "sessions.session_id",
            "sessions.current_run",
            &format!("sessions.{setting}_action"),
        )
    };
    let (mode, effort) = (given("mode"), given("effort"));
    format!(
        "CASE WHEN NOT EXISTS (SELECT 1 FROM outbox o WHERE o.intent_id = {mode}) \
         THEN sessions.mode END, \
         CASE WHEN NOT EXISTS (SELECT 1 FROM outbox o WHERE o.intent_id = {effort}) \
         THEN sessions.effort END"
    )
}

/// The longest wait for a wall-clock deadline, such as a snooze's end:
/// the monotonic clock waited on stops while the machine sleeps.
const WALL_CLOCK_WAIT: Duration = Duration::from_secs(30);

/// How long after a session's catching up failed it is tried again, the
/// first time; each further failure doubles it, up to [`CATCH_UP_RETRY_MAX`].
const CATCH_UP_RETRY: Duration = Duration::from_secs(2);
const CATCH_UP_RETRY_MAX: Duration = Duration::from_secs(300);

/// A worktree's diff stats and base, as read.
pub struct WorktreeDiffs {
    pub path: String,
    pub diff: Option<DiffStat>,
    pub uncommitted: Option<DiffStat>,
    pub commits: u64,
    pub base: Option<String>,
}

pub enum GlobalMsg {
    /// Queues `Welcome` with the current phase and starts broadcasting to
    /// `conn`; answers on `done` once queued.
    Welcome {
        conn: Arc<Conn>,
        protocol: u16,
        done: Sender<()>,
    },
    Closed(ConnId),
    /// Forward a private, transient request only to the channel's app.
    OpenBrowser {
        open: chasm_protocol::OpenBrowser,
        reply: Sender<Result<(), &'static str>>,
    },
    /// Forward an agent's browser call to the channel's app; `reply`
    /// gets the app's answer, or is dropped if the app goes first.
    BrowserCall {
        request: chasm_protocol::BrowserCall,
        reply: Sender<Result<chasm_protocol::BrowserReply, String>>,
    },
    /// The app's answer to browser call `call`, on connection `conn`.
    BrowserReply {
        conn: ConnId,
        call: u64,
        result: Result<chasm_protocol::BrowserReply, String>,
    },
    /// Sends `msg` to every welcomed connection.
    Broadcast(ServerMsg),
    /// The settings changed: merge removal sees the open pull requests
    /// again.
    Rearm,
    /// A session was created, or its harness or approval mode changed.
    Session(SessionId),
    /// What its agent says it starts with may have changed: its row is
    /// built again.
    StartDefaults(SessionId),
    /// A project's stored row changed: its last harness.
    Projects,
    /// What the daemon row reports of chasmd itself may have changed.
    Daemon,
    /// Whether each harness's agents can start may have changed: the
    /// daemon row is published as looked at again.
    Harnesses,
    /// An `Index` or `Workspace` subscription.
    Subscribe {
        conn: Arc<Conn>,
        sub: SubId,
        topic: Topic,
    },
    Unsubscribe {
        conn: ConnId,
        sub: SubId,
    },
    /// A session actor's view of its session changed.
    Facts {
        session: SessionId,
        facts: Box<SessionFacts>,
    },
    /// A project was loaded: its row and current worktrees, as of the
    /// catalog's load `generation`, which grows with each load.
    Project {
        row: ProjectRow,
        worktrees: Vec<WorktreeRow>,
        generation: u64,
    },
    /// A project's worktree diff stats and bases, by worktree path, read
    /// from the catalog's load `generation`.
    Diffs {
        project: ProjectId,
        generation: u64,
        diffs: Vec<WorktreeDiffs>,
    },
    /// Pull requests of a project's worktrees, by worktree path, for the
    /// branch it had when they were read.
    Prs {
        project: ProjectId,
        prs: Vec<(String, Option<String>, Option<PullRequest>)>,
    },
    /// Reload every project's worktrees.
    Refresh,
    /// The profiles in config.yaml, or a project's profile, changed.
    Profiles,
    /// Reload the project at this root: its worktrees changed on disk.
    Reload(PathBuf),
    /// The engine reports facts: have actors decode the sessions whose
    /// checkpoint falls short of their current run's recorded end.
    CatchUp,
    /// A session's actor reported the facts it caught up to.
    CaughtUp(SessionId),
    /// A session couldn't be caught up: it is tried again later.
    CatchUpFailed(SessionId),
    /// The poller read `harness`'s plan usage for the account of `profile`,
    /// or `None` when the account is signed out and any cached reading should
    /// be cleared.
    PlanUsage {
        profile: String,
        harness: Harness,
        usage: Option<chasm_model::PlanUsage>,
    },
    /// The daemon phase may have changed, or chasmd is gone.
    Phase,
    /// Answers once every message sent before it is handled.
    Fence(Sender<()>),
    Panes(
        WorktreeRef,
        Sender<Result<Option<chasm_protocol::pane::Snapshot>, String>>,
    ),
    /// Answers who owns which process ([`crate::jobs`]).
    JobOwners(Sender<crate::jobs::Owners>),
    /// A stop of a run of the session was asked for, failed or completed
    /// ([`crate::stop`]).
    Stop(SessionId),
    /// The session's disposition changed other than by an action's `Ack`:
    /// a removal archived it.
    Disposition(SessionId),
    /// Records the directory run `run` of terminal `terminal` last
    /// reported, if it isn't recorded yet, without waiting out
    /// [`terminals::META_INTERVAL`]; answers whether nothing is left unrecorded. A
    /// run no longer current had it recorded when it stopped being.
    RecordCwd {
        terminal: TerminalId,
        run: RunSeq,
        done: Sender<bool>,
    },
    /// The stored UI state, a layout record or the config may have
    /// changed: the `Workspace` topic is read again. Changed rows go out as
    /// ops, a changed UI state or config as a further snapshot.
    Workspace,
    /// Queues an action's `Ack` behind every row update sent before it.
    Ack(Ack),
    /// A terminal was created, given a new run or closed: its row is read
    /// again from the `terminals` table.
    Terminal(TerminalId),
    /// Terminals may have been closed: rows of terminals no longer open
    /// are dropped.
    ClosedTerminals,
    /// Sessions may have been discarded ([`crate::discard`]): rows of
    /// sessions no longer stored are dropped.
    Discarded,
    /// A run's state changed. Only a terminal's current run matters.
    RunState {
        session: String,
        run: String,
        state: RunState,
        detail: String,
    },
    /// The [`MetaInbox`] has metadata of a PTY run.
    TerminalMeta {
        terminal: String,
        run: String,
    },
    /// A worktree operation's row changed, or with `None` is gone.
    WorktreeOp {
        id: ActionId,
        row: Option<Box<WorktreeOpRow>>,
    },
    MergeStarted(WorktreeMergeRow),
    MergeFinished(ActionId),
}

/// An action's `Ack`, for the actors that publish what the action changed
/// to queue on `conn` after it. `done` is told once it is queued.
pub struct Ack {
    pub conn: Arc<Conn>,
    pub msg: ServerMsg,
    pub done: Sender<()>,
    /// The session whose disposition or name the action may have changed,
    /// to be read again first. Its session actor's facts went ahead of the
    /// `Ack`, so they are as new as those the action decided on.
    pub disposition: Option<SessionId>,
}

/// What the actor needs from the rest of chasmd.
pub struct Setup {
    pub shared: Weak<Shared>,
    pub db: Connection,
    pub cache_path: PathBuf,
    pub instance: InstanceId,
    pub projection_epoch: u64,
    pub catalog: Sender<super::catalog::Load>,
    pub meta: Arc<MetaInbox>,
    pub settings: Arc<crate::config::Settings>,
    /// This actor's own inbox, for what its poller reports.
    pub global: Sender<GlobalMsg>,
}

struct SessionEntry {
    harness: Harness,
    /// The profile whose session it is.
    profile: String,
    approvals: ApprovalMode,
    /// The model, mode and effort chosen for its next turns.
    chosen: Chosen,
    /// The mode its current run was launched with, if not `approvals`.
    run_approvals: Option<ApprovalMode>,
    cwd: String,
    /// The agent that started the session, if one did.
    parent: Option<SessionId>,
    /// The session it is a side chat of, if it is one.
    side_chat_of: Option<SessionId>,
    /// `cwd` with symlinks resolved, as git reports worktree paths.
    real_cwd: PathBuf,
    created_ms: i64,
    facts: SessionFacts,
    disposition: disposition::Stored,
    /// A stop of one of its runs that hasn't completed.
    stop: Option<RunStop>,
    /// The effort it started with where nothing chose one, as last read
    /// for a session that ran: read again when the app opens it or its
    /// agent tells, not each time its row is built.
    start_effort: Option<Preset>,
}

impl SessionEntry {
    fn new(
        harness: Harness,
        cwd: String,
        created_ms: i64,
        facts: SessionFacts,
        disposition: disposition::Stored,
    ) -> Self {
        let real_cwd = std::fs::canonicalize(&cwd).unwrap_or_else(|_| PathBuf::from(&cwd));
        Self {
            harness,
            profile: String::new(),
            approvals: ApprovalMode::default(),
            chosen: Chosen::default(),
            run_approvals: None,
            cwd,
            parent: None,
            side_chat_of: None,
            real_cwd,
            created_ms,
            facts,
            disposition,
            stop: None,
            start_effort: None,
        }
    }

    fn snooze(&self) -> Option<&disposition::Snooze> {
        self.disposition.snooze.as_ref()
    }
}

/// The Index topic's rows.
#[derive(Default)]
struct Index {
    phase: Option<DaemonPhase>,
    sessions: BTreeMap<SessionId, SessionSummary>,
    projects: BTreeMap<ProjectId, ProjectRow>,
    worktrees: BTreeMap<(ProjectId, String), WorktreeRow>,
    terminals: BTreeMap<TerminalId, TerminalRow>,
    worktree_ops: BTreeMap<ActionId, WorktreeOpRow>,
    merges: BTreeMap<ActionId, WorktreeMergeRow>,
    usage: Vec<HarnessUsage>,
    /// Why the last agent started without chasm's plugin, as published.
    plugin_problem: Option<String>,
    /// The profiles config.yaml sets, whose rows are shown; the rows of
    /// others are kept but not published.
    known: BTreeSet<String>,
    /// The config in force, for the profiles and harnesses it sets.
    settings: Arc<crate::config::Settings>,
}

impl Index {
    fn daemon(&self) -> Option<DaemonRow> {
        let config = self.settings.config();
        Some(DaemonRow {
            phase: self.phase.clone()?,
            harnesses: harnesses(&config),
            usage: self.usage.clone(),
            plugin_problem: self.plugin_problem.clone(),
            profiles: profiles(&config),
        })
    }

    /// Whether project `id`'s rows are published: no profile is chosen
    /// for it yet, or config.yaml sets the one that is.
    fn project_shown(&self, id: &ProjectId) -> bool {
        (self.projects.get(id))
            .is_none_or(|p| (p.profile.as_ref()).is_none_or(|id| self.known.contains(id)))
    }

    /// `row` as published, or the key to remove for one that isn't: the
    /// rows of a profile config.yaml doesn't set, and their links to
    /// them, are left out.
    fn shown(&self, row: Row) -> Result<Row, Key> {
        match row {
            Row::WorktreeMerge(m) if !self.project_shown(&m.worktree.project) => {
                Err(Key::WorktreeMerge { id: m.id })
            }
            Row::Project(p) if !self.project_shown(&p.id) => Err(Key::Project { id: p.id }),
            Row::Worktree(w) if !self.project_shown(&w.project) => Err(Key::Worktree {
                project: w.project,
                path: w.path,
            }),
            Row::Session(s) if !self.known.contains(&s.profile) => Err(Key::Session { id: s.id }),
            Row::Session(mut s) => {
                if s.project.as_ref().is_some_and(|p| !self.project_shown(p)) {
                    s.project = None;
                    s.worktree = None;
                }
                Ok(Row::Session(s))
            }
            row => Ok(row),
        }
    }

    /// `op` as published ([`Self::shown`]).
    fn op(&self, op: Op) -> Op {
        match op {
            Op::Upsert(row) => match self.shown(*row) {
                Ok(row) => Op::Upsert(Box::new(row)),
                Err(key) => Op::Remove(key),
            },
            op => op,
        }
    }

    fn snapshot(&self) -> TopicSnapshot {
        let mut rows = Vec::new();
        rows.extend(self.daemon().map(Row::Daemon));
        let shown = |row| self.shown(row).ok();
        rows.extend(
            self.projects
                .values()
                .cloned()
                .map(Row::Project)
                .filter_map(shown),
        );
        rows.extend(
            self.worktrees
                .values()
                .cloned()
                .map(Row::Worktree)
                .filter_map(shown),
        );
        rows.extend(
            self.sessions
                .values()
                .cloned()
                .map(Row::Session)
                .filter_map(shown),
        );
        rows.extend(self.terminals.values().cloned().map(Row::Terminal));
        rows.extend(
            self.merges
                .values()
                .cloned()
                .map(Row::WorktreeMerge)
                .filter_map(shown),
        );
        rows.extend(
            self.worktree_ops
                .values()
                .cloned()
                .map(|o| Row::WorktreeOp(Box::new(o))),
        );
        TopicSnapshot::Index { rows }
    }
}

struct Actor {
    setup: Setup,
    welcomed: HashMap<ConnId, Arc<Conn>>,
    subs: Vec<(Arc<Conn>, SubId)>,
    /// `Workspace` subscriptions.
    workspace: Vec<(Arc<Conn>, SubId)>,
    /// Browser calls the app hasn't answered, by call, with the app's
    /// connection.
    browser_calls: HashMap<u64, (ConnId, Sender<Result<chasm_protocol::BrowserReply, String>>)>,
    next_browser_call: u64,
    sessions: BTreeMap<SessionId, SessionEntry>,
    /// Working directories handed to the catalog.
    cataloged: HashSet<String>,
    /// Open terminals, as folded; their rows in `index` are as published.
    terminals: Terminals,
    index: Index,
    /// The `Workspace` topic as published.
    published: WorkspaceState,
    /// Sessions loaded from a checkpoint short of their run's end, until
    /// [`GlobalMsg::CatchUp`].
    stale: Vec<SessionId>,
    /// Sessions whose catching up failed: when each is tried again, while
    /// it waits to be, and how long it waits after its next failure.
    catch_up_retry: HashMap<SessionId, (Option<Instant>, Duration)>,
    /// The sessions whose published row says they work.
    working: HashSet<SessionId>,
    /// Sessions whose title mentions one whose title changed or that is
    /// gone, to publish again with the next ops.
    mentioning: BTreeSet<SessionId>,
    /// When the keep-awake assertion is looked at again, while it is
    /// wanted.
    awake_check: Option<Instant>,
    /// Each project's latest catalog load generation, whose worktree rows
    /// are published.
    generations: HashMap<ProjectId, u64>,
    /// Each project's kind and profile, as its sessions were last placed
    /// by.
    listed: HashMap<ProjectId, (ProjectKind, Option<String>)>,
    /// The sessions' attention edges, lapses and snooze wakes.
    attention: Attention,
    /// Reads Claude's plan usage from Anthropic.
    usage_poll: Sender<crate::claude_usage::Poll>,
    /// Reads Antigravity's plan usage from `agy`.
    agy_usage_poll: Sender<crate::agy_usage::Poll>,
    /// The newest usage the poller read, by profile and harness.
    polled: BTreeMap<(String, Harness), chasm_model::PlanUsage>,
}

/// The `Workspace` topic's state.
#[derive(Clone, Default, PartialEq)]
struct WorkspaceState {
    /// The active profile, whose UI state and selection these are.
    profile: String,
    ui_state: Option<String>,
    /// The projects the sidebar lists, in order.
    sidebar_projects: Vec<ProjectId>,
    /// The display preferences, the same for every profile.
    display: Option<String>,
    config: Option<AppConfig>,
    layouts: BTreeMap<(String, String), WorktreeLayout>,
    selection: Option<WorkspaceSelection>,
}

impl WorkspaceState {
    /// Reads it in one transaction, so it is one committed state, with
    /// `config` as chasmd holds it.
    fn read(
        db: &Connection,
        profiles: &chasm_config::Config,
        config: Option<AppConfig>,
    ) -> rusqlite::Result<Self> {
        let tx = db.unchecked_transaction()?;
        let profile = crate::profile::active(&tx, profiles)?;
        let state = Self {
            ui_state: crate::layout::ui_state_of(&tx, &profile)?,
            sidebar_projects: crate::sidebar::list(&tx)?,
            display: crate::layout::display_state(&tx)?,
            config,
            layouts: crate::layout::layouts(&tx)?
                .into_iter()
                .map(|l| ((l.worktree.project.0.clone(), l.worktree.path.clone()), l))
                .collect(),
            selection: crate::layout::selection_of(&tx, &profile)?,
            profile,
        };
        tx.finish()?;
        Ok(state)
    }

    fn snapshot(&self) -> TopicSnapshot {
        let mut rows: Vec<Row> = self
            .layouts
            .values()
            .cloned()
            .map(Row::WorktreeLayout)
            .collect();
        rows.extend(self.selection.clone().map(Row::WorkspaceSelection));
        TopicSnapshot::Workspace {
            ui_state: self.ui_state.clone(),
            display: self.display.clone(),
            config: self.config.clone().map(Box::new),
            profile: Some(self.profile.clone()),
            sidebar_projects: self.sidebar_projects.clone(),
            rows,
        }
    }

    /// The ops that turn `self` into `next`, whose profile, UI state and
    /// config are the same.
    fn ops(&self, next: &Self) -> Vec<Op> {
        let mut ops = Vec::new();
        for (key, layout) in &self.layouts {
            if !next.layouts.contains_key(key) {
                ops.push(Op::Remove(Key::WorktreeLayout {
                    worktree: layout.worktree.clone(),
                }));
            }
        }
        for (key, layout) in &next.layouts {
            if self.layouts.get(key) != Some(layout) {
                ops.push(Op::Upsert(Box::new(Row::WorktreeLayout(layout.clone()))));
            }
        }
        if self.selection != next.selection {
            ops.push(match &next.selection {
                Some(s) => Op::Upsert(Box::new(Row::WorkspaceSelection(s.clone()))),
                None => Op::Remove(Key::WorkspaceSelection {}),
            });
        }
        ops
    }
}

pub fn run(setup: Setup, rx: Receiver<GlobalMsg>) {
    let settings = setup.settings.clone();
    let global = setup.global.clone();
    let mut actor = Actor {
        setup,
        welcomed: HashMap::new(),
        subs: Vec::new(),
        workspace: Vec::new(),
        browser_calls: HashMap::new(),
        next_browser_call: 0,
        sessions: BTreeMap::new(),
        cataloged: HashSet::new(),
        terminals: Terminals::default(),
        index: Index {
            settings,
            ..Index::default()
        },
        published: WorkspaceState::default(),
        stale: Vec::new(),
        mentioning: BTreeSet::new(),
        catch_up_retry: HashMap::new(),
        working: HashSet::new(),
        awake_check: None,
        generations: HashMap::new(),
        listed: HashMap::new(),
        attention: Attention::default(),
        usage_poll: crate::claude_usage::spawn(global.clone()),
        agy_usage_poll: crate::agy_usage::spawn(global),
        polled: BTreeMap::new(),
    };
    actor.index.phase = Some(actor.phase());
    actor.load();
    actor.reload_workspace();
    actor.keep_awake();
    loop {
        let next = actor.next_deadline();
        let msg = match next {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return,
            },
        };
        if let Some(msg) = msg {
            actor.handle(msg);
        }
        if actor.setup.shared.strong_count() == 0 {
            return;
        }
        actor.flush_terminals();
        actor.lapse_attention();
        actor.retry_catch_up();
        actor.update_phase();
        actor.keep_awake();
    }
}

impl Actor {
    /// When the actor next has something to do unasked: a terminal change
    /// to flush, a cause that lapses, a session to catch up again or the
    /// keep-awake assertion to look at.
    fn next_deadline(&self) -> Option<Instant> {
        let lapse = self.attention.next_lapse().map(|at| {
            let left = u64::try_from(at.saturating_sub(now_ms())).unwrap_or(0);
            Instant::now() + Duration::from_millis(left).min(WALL_CLOCK_WAIT)
        });
        let retry = self.catch_up_retry.values().filter_map(|(at, _)| *at);
        [self.terminals.next_flush(), lapse, self.awake_check]
            .into_iter()
            .flatten()
            .chain(retry)
            .min()
    }

    /// Holds the machine awake while a session works, as `power.keep_awake`
    /// says ([`crate::power`]), and looks at it again in a while if so, in
    /// case its holder exited on its own.
    fn keep_awake(&mut self) {
        let Some(shared) = self.setup.shared.upgrade() else {
            return;
        };
        let setting = shared.settings.config().power.keep_awake;
        let want = crate::power::wanted(setting, !self.working.is_empty());
        shared.awake.set(want);
        self.awake_check = want.then(|| Instant::now() + crate::power::CHECK);
    }

    /// Reads the `Workspace` topic again and publishes what changed. A
    /// failed read publishes nothing: the next one catches up.
    fn reload_workspace(&mut self) {
        let config = Some(self.setup.settings.app());
        let next = match WorkspaceState::read(&self.setup.db, &self.setup.settings.config(), config)
        {
            Ok(next) => next,
            Err(e) => return eprintln!("chasmd: cannot read the workspace: {e}"),
        };
        if next == self.published {
            return;
        }
        // A default mode set, say.
        if self.published.config.is_some() && next.config != self.published.config {
            self.republish_new_sessions();
        }
        if next.profile != self.published.profile
            || next.ui_state != self.published.ui_state
            || next.sidebar_projects != self.published.sidebar_projects
            || next.display != self.published.display
            || next.config != self.published.config
        {
            let snapshot = next.snapshot();
            self.workspace
                .retain(|(conn, sub)| conn.push_snapshot(*sub, snapshot.clone()));
        } else {
            let ops = self.published.ops(&next);
            self.workspace.retain(|(conn, sub)| {
                conn.push_ops(*sub, ops.clone(), || next.snapshot())
                    .is_some()
            });
        }
        let retarget =
            next.profile != self.published.profile || next.config != self.published.config;
        let switched = next.profile != self.published.profile;
        self.published = next;
        if retarget {
            self.point_usage_poll();
        }
        if switched {
            // Usage is the active profile's: what it shows is another
            // profile's now, or none was chosen until now.
            self.update_usage();
        }
    }

    /// Has the pollers read the usage of the active profile's accounts.
    fn point_usage_poll(&mut self) {
        let id = self.published.profile.clone();
        let config = self.setup.settings.config();
        if let Ok(profile) = crate::profile::Profile::resolve(&config, &id) {
            let claude_dir = profile.claude_dir();
            let _ = (self.usage_poll).send(crate::claude_usage::Poll::Profile {
                id: id.clone(),
                claude_dir,
            });
            let agy_env = profile
                .unavailable(Harness::Agy)
                .is_none()
                .then(|| {
                    crate::launch::child_env(
                        &profile,
                        None,
                        std::env::vars_os(),
                        crate::harness::agy::inherits,
                    )
                    .ok()
                })
                .flatten();
            if agy_env.is_none() && self.polled.remove(&(id.clone(), Harness::Agy)).is_some() {
                self.update_usage();
            }
            let _ =
                (self.agy_usage_poll).send(crate::agy_usage::Poll::Profile { id, env: agy_env });
        }
    }

    fn phase(&self) -> DaemonPhase {
        self.setup
            .shared
            .upgrade()
            .map_or(DaemonPhase::ShuttingDown {}, |shared| shared.daemon_phase())
    }

    /// Reads every session and project chasmd knows, and asks the catalog
    /// for their worktrees.
    fn load(&mut self) {
        self.index.known = crate::ownership::known(&self.setup.settings.config());
        if let Err(e) = self.load_sessions() {
            eprintln!("chasmd: cannot list sessions for the index: {e}");
        }
        match projects(&self.setup.db) {
            Ok(rows) => {
                for row in rows {
                    let (id, root) = (row.id.clone(), row.root.clone());
                    self.index.projects.insert(row.id.clone(), row);
                    // A registered project is read whatever else is listed;
                    // by its id, as each profile's Home is at the same path.
                    self.cataloged.insert(root.clone());
                    let _ = (self.setup.catalog).send(super::catalog::Load::project(id, root));
                }
            }
            Err(e) => eprintln!("chasmd: cannot list projects: {e}"),
        }
        match crate::worktree::rows(&self.setup.db) {
            Ok(rows) => self.index.worktree_ops = rows.into_iter().map(|r| (r.id, r)).collect(),
            Err(e) => eprintln!("chasmd: cannot list worktree operations: {e}"),
        }
        self.terminals
            .load(&self.setup.db, &mut self.index.terminals);
        let cwds: Vec<String> = self.sessions.values().map(|s| s.cwd.clone()).collect();
        for cwd in cwds {
            self.catalog(&cwd);
        }
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        for id in ids {
            self.summarize(id);
        }
        self.update_usage();
    }

    /// Reads every stored session, in one transaction, each table at once.
    fn load_sessions(&mut self) -> rusqlite::Result<()> {
        let cache = cache::open_reader(&self.setup.cache_path)?;
        let db = self.setup.db.unchecked_transaction()?;
        let mut controls = crate::command::index_controls(&db)
            .inspect_err(|e| eprintln!("chasmd: cannot read the sessions' composers: {e}"))
            .ok();
        let mut dispositions = disposition::all(&db)?;
        // Few sessions have a stop that hasn't completed.
        let stopping: HashSet<String> = db
            .prepare("SELECT session_id FROM stop_intents WHERE completed_ms IS NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt = db.prepare(&format!(
            "SELECT session_id, cwd, current_run, created_at, harness, ask_approvals, model, \
                 run_ask_approvals, profile_id, parent_session, {}, side_chat_of \
             FROM sessions ORDER BY session_id",
            pending_choices_sql()
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                    crate::harness::column(r, 4)?,
                ),
                (
                    approvals(r, 5)?,
                    chosen(r, 6, 10, 11)?,
                    run_approvals(r, 5, 7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, Option<String>>(12)?,
                ),
            ))
        })?;
        let config = self.setup.settings.config();
        let mut agent_titles =
            AgentTitles::new(self.setup.cache_path.with_file_name(INDEX_FILE), &config);
        for row in rows {
            let (
                (id, cwd, run, created_ms, harness),
                (approvals, chosen, run_approvals, profile, parent, side_chat_of),
            ) = row?;
            let Ok(session) = id.parse::<SessionId>() else {
                continue;
            };
            // Facts of a run that is over, read to its end, are whole.
            let mut whole = true;
            let (mut live, last_activity_ms) = match run {
                Some(run) => {
                    let (live, stale, last_activity_ms) =
                        cold_live(&db, &cache, session, harness, &run);
                    if stale {
                        self.stale.push(session);
                    }
                    whole = !stale && matches!(live.run, chasm_model::RunState::Ended { .. });
                    (live, last_activity_ms)
                }
                None => (LiveState::default(), 0),
            };
            if let Some(provider) = &live.provider_session {
                live.title = agent_titles.get(harness, &profile, provider);
            }
            let facts = SessionFacts::from_live(&session, &live, created_ms.max(last_activity_ms));
            let control = match controls.as_mut().and_then(|c| c.remove(&id)) {
                Some(control) => Ok(control),
                None => crate::command::control(&db, &id),
            };
            let facts = match control {
                Ok(control) => facts.with_control(&session, &live, &control),
                Err(e) => {
                    eprintln!("chasmd: session {id}: {e}");
                    facts
                }
            };
            let disposition = dispositions.remove(&id).unwrap_or_default();
            let mut entry = SessionEntry::new(harness, cwd, created_ms, facts, disposition);
            entry.profile = profile;
            entry.parent = parent.and_then(|p| p.parse().ok());
            entry.side_chat_of = side_chat_of.and_then(|p| p.parse().ok());
            entry.approvals = approvals;
            entry.chosen = chosen;
            entry.run_approvals = run_approvals;
            if stopping.contains(&id) {
                entry.stop = crate::stop::pending(&db, &id)?;
            }
            self.attention.loaded(session, whole);
            self.sessions.insert(session, entry);
        }
        drop(stmt);
        db.finish()
    }

    fn handle(&mut self, msg: GlobalMsg) {
        match msg {
            GlobalMsg::Welcome {
                conn,
                protocol,
                done,
            } => {
                let phase = self.phase();
                conn.push_global(ServerMsg::Welcome {
                    protocol,
                    instance: self.setup.instance,
                    build_id: chasm_build::BUILD_ID.to_owned(),
                    build_seq: chasm_build::BUILD_SEQ,
                    projection_epoch: self.setup.projection_epoch,
                    phase,
                });
                self.welcomed.insert(conn.id, conn);
                let _ = done.send(());
            }
            GlobalMsg::OpenBrowser { open, reply } => {
                let _ = reply.send(self.open_browser(open));
            }
            GlobalMsg::BrowserCall { request, reply } => {
                // The app answers every call, if late; an entry whose
                // asker gave up waits for that answer or the app to go.
                self.next_browser_call += 1;
                let call = self.next_browser_call;
                match self.app_for(request.session) {
                    Ok(app) => {
                        let id = app.id;
                        if app.push_global(ServerMsg::BrowserCall { call, request }) {
                            self.browser_calls.insert(call, (id, reply));
                        } else {
                            let _ = reply.send(Err("the chasm app disconnected".into()));
                        }
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e.into()));
                    }
                }
            }
            GlobalMsg::BrowserReply { conn, call, result } => {
                if let Some((app, _)) = self.browser_calls.get(&call)
                    && *app == conn
                    && let Some((_, reply)) = self.browser_calls.remove(&call)
                {
                    let _ = reply.send(result);
                }
            }
            GlobalMsg::Broadcast(msg) => self.broadcast(msg),
            GlobalMsg::Rearm => self.rearm(),
            GlobalMsg::Closed(id) => {
                self.welcomed.remove(&id);
                self.browser_calls.retain(|_, (conn, _)| *conn != id);
                self.subs.retain(|(conn, _)| conn.id != id);
                self.workspace.retain(|(conn, _)| conn.id != id);
            }
            GlobalMsg::Subscribe { conn, sub, topic } => match topic {
                Topic::Index {} => {
                    if conn.subscribe(sub, self.index.snapshot()) {
                        self.subs.push((conn, sub));
                    }
                }
                Topic::Workspace {} => {
                    if conn.subscribe(sub, self.published.snapshot()) {
                        self.workspace.push((conn, sub));
                    }
                }
                _ => unreachable!("session topics go to their session"),
            },
            GlobalMsg::Workspace => self.reload_workspace(),
            GlobalMsg::Unsubscribe { conn, sub } => {
                self.workspace.retain(|(c, s)| !(c.id == conn && *s == sub));
                if let Some(ix) = self
                    .subs
                    .iter()
                    .position(|(c, s)| c.id == conn && *s == sub)
                {
                    let (conn, _) = self.subs.remove(ix);
                    conn.unsubscribe(sub);
                } else if let Some(conn) = self.welcomed.get(&conn) {
                    conn.unsubscribe(sub);
                }
            }
            GlobalMsg::Session(session) => {
                if let Some(entry) = self.sessions.get_mut(&session) {
                    let row = self
                        .setup
                        .db
                        .query_row(
                            &format!(
                                "SELECT harness, ask_approvals, model, run_ask_approvals, {} \
                                 FROM sessions WHERE session_id = ?1",
                                pending_choices_sql()
                            ),
                            [session.to_string()],
                            |r| {
                                Ok((
                                    crate::harness::column(r, 0)?,
                                    approvals(r, 1)?,
                                    chosen(r, 2, 4, 5)?,
                                    run_approvals(r, 1, 3)?,
                                ))
                            },
                        )
                        .optional();
                    let current = (
                        entry.harness,
                        entry.approvals,
                        entry.chosen.clone(),
                        entry.run_approvals,
                    );
                    match row {
                        Ok(Some(choice)) if choice != current => {
                            (
                                entry.harness,
                                entry.approvals,
                                entry.chosen,
                                entry.run_approvals,
                            ) = choice;
                            self.publish_session(session);
                        }
                        Ok(_) => {}
                        Err(e) => eprintln!("chasmd: cannot read session {session}: {e}"),
                    }
                } else {
                    // A session can be created with a queued prompt.
                    let live = LiveState::default();
                    let mut facts = SessionFacts::from_live(&session, &live, 0);
                    match crate::command::control(&self.setup.db, &session.to_string()) {
                        Ok(control) => facts = facts.with_control(&session, &live, &control),
                        Err(e) => eprintln!("chasmd: session {session}: {e}"),
                    }
                    if self.adopt(session, facts) {
                        self.publish_session(session);
                    }
                }
            }
            GlobalMsg::Facts { session, facts } => {
                let mut facts = *facts;
                match self.sessions.get_mut(&session) {
                    Some(entry) => {
                        // Keep activity monotonic across actor loads and replays.
                        facts.last_activity_ms =
                            facts.last_activity_ms.max(entry.facts.last_activity_ms);
                        // Nor does a title the actor couldn't read yet go.
                        if facts.title.is_none() {
                            facts.title.clone_from(&entry.facts.title);
                        }
                        // Even unchanged, they are whole now, which may
                        // wake its snooze.
                        self.attention.reported(session);
                        if entry.facts == facts && entry.snooze().is_none() {
                            return;
                        }
                        let usage = entry.facts.plan_usage != facts.plan_usage;
                        let agy_turn_ended = entry.harness == Harness::Agy
                            && entry.facts.turn_since_ms.is_some()
                            && facts.turn_since_ms.is_none();
                        entry.facts = facts;
                        if usage {
                            // A turn reported: Claude's own figure has
                            // likely moved too.
                            let _ = self.usage_poll.send(crate::claude_usage::Poll::Now);
                            self.update_usage();
                        }
                        if agy_turn_ended {
                            // An agy turn ended: its quota has likely moved.
                            let _ = self.agy_usage_poll.send(crate::agy_usage::Poll::Now);
                        }
                    }
                    None => {
                        if !self.adopt(session, facts) {
                            return;
                        }
                        self.attention.reported(session);
                        self.update_usage();
                    }
                }
                self.publish_session(session);
            }
            GlobalMsg::Project {
                row,
                worktrees,
                generation,
            } => {
                self.generations.insert(row.id.clone(), generation);
                self.project(row, worktrees);
            }
            GlobalMsg::Profiles => self.reprofile(),
            GlobalMsg::Harnesses => self.push_daemon(),
            GlobalMsg::Daemon => {
                let problem = (self.setup.shared.upgrade())
                    .and_then(|shared| shared.engine().plugins().problem());
                if problem != self.index.plugin_problem {
                    self.index.plugin_problem = problem;
                    self.push_daemon();
                }
            }
            GlobalMsg::Projects => match projects(&self.setup.db) {
                Ok(rows) => {
                    let ops = (rows.into_iter())
                        .filter_map(|row| self.reread_project(row))
                        .flatten()
                        .collect();
                    self.push(ops);
                }
                Err(e) => eprintln!("chasmd: cannot read projects: {e}"),
            },
            GlobalMsg::Diffs {
                project,
                generation,
                diffs,
            } => {
                // Read from a load older than the rows published, they may
                // be of another HEAD or branch: a newer read follows.
                if self.generations.get(&project) == Some(&generation) {
                    self.diffs(project, diffs);
                }
            }
            GlobalMsg::Prs { project, prs } => self.prs(project, prs),
            GlobalMsg::Refresh => {
                let projects: Vec<(ProjectId, String)> = (self.index.projects.values())
                    .map(|p| (p.id.clone(), p.root.clone()))
                    .collect();
                for (id, root) in projects {
                    let _ = (self.setup.catalog).send(super::catalog::Load::project(id, root));
                }
            }
            GlobalMsg::Reload(root) => {
                let _ = self.setup.catalog.send(super::catalog::Load::path(root));
            }
            GlobalMsg::PlanUsage {
                profile,
                harness,
                usage,
            } => {
                let Some(usage) = usage else {
                    if self.polled.remove(&(profile, harness)).is_some() {
                        self.update_usage();
                    }
                    return;
                };
                let config = self.setup.settings.config();
                if harness == Harness::Agy
                    && crate::profile::Profile::resolve(&config, &profile)
                        .is_ok_and(|p| p.unavailable(Harness::Agy).is_some())
                {
                    return;
                }
                self.polled.insert((profile, harness), usage);
                self.update_usage();
            }
            GlobalMsg::Phase => {}
            GlobalMsg::CatchUp => self.catch_up(),
            GlobalMsg::CaughtUp(session) => {
                self.catch_up_retry.remove(&session);
                self.attention.caught_up(session);
                // Its facts are whole now: a cause that arose while chasmd
                // was down wakes its snooze.
                if self.sessions.contains_key(&session) {
                    self.publish_session(session);
                }
            }
            GlobalMsg::CatchUpFailed(session) => self.catch_up_failed(session),
            GlobalMsg::Panes(worktree, reply) => {
                let snapshot = crate::layout::panes::snapshot(
                    &self.setup.db,
                    &self.setup.settings.config(),
                    worktree,
                    &self.index.terminals,
                );
                let _ = reply.send(snapshot.map_err(|e| e.to_string()));
            }
            GlobalMsg::Fence(done) => {
                let _ = done.send(());
            }
            GlobalMsg::JobOwners(reply) => {
                let _ = reply.send(crate::jobs::Owners {
                    sessions: (self.sessions.iter())
                        .map(|(id, e)| (*id, e.real_cwd.clone(), e.facts.turn_since_ms, e.harness))
                        .collect(),
                    terminals: (self.index.terminals.values())
                        .map(|t| (t.id, t.worktree.clone()))
                        .collect(),
                    // Not a folder project's: every process in `~` isn't
                    // Home's, and no removed worktree is beside one.
                    worktrees: (self.index.worktrees.values())
                        .filter(|w| {
                            (self.index.projects.get(&w.project)).is_some_and(|p| p.kind.is_git())
                        })
                        .map(|w| WorktreeRef {
                            project: w.project.clone(),
                            path: w.path.clone(),
                        })
                        .collect(),
                });
            }
            GlobalMsg::Stop(id) => {
                // Unread, the row keeps the stop it shows.
                let Ok(stop) = crate::stop::pending(&self.setup.db, &id.to_string())
                    .inspect_err(|e| eprintln!("chasmd: cannot read session {id}'s stop: {e}"))
                else {
                    return;
                };
                if let Some(entry) = self.sessions.get_mut(&id) {
                    entry.stop = stop;
                    self.publish_session(id);
                }
            }
            GlobalMsg::RecordCwd {
                terminal,
                run,
                done,
            } => {
                let recorded = self.terminals.record_now(&self.setup.db, terminal, run);
                let _ = done.send(recorded);
            }
            GlobalMsg::Ack(ack) => {
                if let Some(session) = ack.disposition {
                    self.reload_disposition(session);
                }
                ack.conn.push_global(ack.msg);
                let _ = ack.done.send(());
            }
            GlobalMsg::Disposition(session) => self.reload_disposition(session),
            GlobalMsg::StartDefaults(session) => {
                let Some(entry) = self.sessions.get(&session) else {
                    return;
                };
                if !matches!(entry.facts.status, SessionStatus::New {}) {
                    let effort = self.start_defaults(session).and_then(|d| d.effort);
                    let entry = self.sessions.get_mut(&session).expect("tracked");
                    if entry.start_effort == effort {
                        return;
                    }
                    entry.start_effort = effort;
                }
                self.publish_session(session);
            }
            GlobalMsg::Terminal(id) => {
                let op = self
                    .terminals
                    .reload(&self.setup.db, &mut self.index.terminals, id);
                self.push_op(op);
            }
            GlobalMsg::ClosedTerminals => {
                let ops = self
                    .terminals
                    .drop_closed(&self.setup.db, &mut self.index.terminals);
                if !ops.is_empty() {
                    self.push(ops);
                }
            }
            GlobalMsg::Discarded => self.drop_discarded_sessions(),
            GlobalMsg::RunState {
                session,
                run,
                state,
                detail,
            } => {
                let op = self.terminals.state(
                    &self.setup.db,
                    &mut self.index.terminals,
                    &session,
                    &run,
                    &state,
                    &detail,
                );
                self.push_op(op);
            }
            GlobalMsg::TerminalMeta { terminal, run } => {
                let folded = self.terminals.meta(
                    &self.setup.db,
                    &mut self.index.terminals,
                    &self.setup.meta,
                    &terminal,
                    &run,
                    Instant::now(),
                );
                if let Some(notice) = folded.notice {
                    self.broadcast(notice);
                }
                self.push_op(folded.op);
            }
            GlobalMsg::MergeStarted(row) => {
                self.index.merges.insert(row.id, row.clone());
                self.push(vec![Op::Upsert(Box::new(Row::WorktreeMerge(row)))]);
            }
            GlobalMsg::MergeFinished(id) => {
                self.index.merges.remove(&id);
                self.push(vec![Op::Remove(Key::WorktreeMerge { id })]);
            }
            GlobalMsg::WorktreeOp { id, row } => match row {
                Some(row) => {
                    if self.index.worktree_ops.get(&id) != Some(&*row) {
                        self.index.worktree_ops.insert(id, (*row).clone());
                        self.push(vec![Op::Upsert(Box::new(Row::WorktreeOp(row)))]);
                    }
                }
                None => {
                    if self.index.worktree_ops.remove(&id).is_some() {
                        self.push(vec![Op::Remove(Key::WorktreeOp { id })]);
                    }
                }
            },
        }
    }

    fn drop_discarded_sessions(&mut self) {
        let stored = self
            .setup
            .db
            .prepare_cached("SELECT session_id FROM sessions")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<HashSet<String>>>()
            });
        let stored = match stored {
            Ok(stored) => stored,
            Err(e) => return eprintln!("chasmd: cannot list the sessions: {e}"),
        };
        let gone: Vec<SessionId> = (self.sessions.keys())
            .filter(|id| !stored.contains(&id.to_string()))
            .copied()
            .collect();
        let mut ops = Vec::new();
        for id in gone {
            self.sessions.remove(&id);
            self.attention.forget(id);
            self.stale.retain(|s| *s != id);
            self.catch_up_retry.remove(&id);
            self.working.remove(&id);
            if self.index.sessions.remove(&id).is_some() {
                ops.push(Op::Remove(Key::Session { id }));
            }
            self.mentioning.extend(self.mentioning(id));
        }
        if !ops.is_empty() {
            self.push(ops);
        }
    }

    /// Publishes the terminal changes whose wait is over.
    fn flush_terminals(&mut self) {
        let ops = self
            .terminals
            .flush(&self.setup.db, &mut self.index.terminals, Instant::now());
        for op in ops {
            self.push(vec![op]);
        }
    }

    /// Publishes `op`, if there is one.
    fn push_op(&mut self, op: Option<Op>) {
        if let Some(op) = op {
            self.push(vec![op]);
        }
    }

    /// Starts tracking a session created since the actor started, from its
    /// `sessions` row. Sessions chasmd didn't create have none and stay out
    /// of the index.
    fn adopt(&mut self, session: SessionId, facts: SessionFacts) -> bool {
        let row = self
            .setup
            .db
            .query_row(
                &format!(
                    "SELECT cwd, created_at, harness, ask_approvals, model, run_ask_approvals, \
                     profile_id, parent_session, {}, side_chat_of FROM sessions \
                     WHERE session_id = ?1",
                    pending_choices_sql()
                ),
                [session.to_string()],
                |r| {
                    Ok((
                        (
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            crate::harness::column(r, 2)?,
                            approvals(r, 3)?,
                        ),
                        (
                            chosen(r, 4, 8, 9)?,
                            run_approvals(r, 3, 5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, Option<String>>(7)?,
                            r.get::<_, Option<String>>(10)?,
                        ),
                    ))
                },
            )
            .optional()
            .inspect_err(|e| eprintln!("chasmd: cannot read session {session}: {e}"));
        let Ok(Some((
            (cwd, created_ms, harness, approvals),
            (chosen, run_approvals, profile, parent, side_chat_of),
        ))) = row
        else {
            return false;
        };
        let disposition = match disposition::read(&self.setup.db, &session.to_string()) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("chasmd: cannot read session {session}'s disposition: {e}");
                disposition::Stored::default()
            }
        };
        self.catalog(&cwd);
        let mut entry = SessionEntry::new(harness, cwd, created_ms, facts, disposition);
        entry.profile = profile;
        entry.parent = parent.and_then(|p| p.parse().ok());
        entry.side_chat_of = side_chat_of.and_then(|p| p.parse().ok());
        entry.approvals = approvals;
        entry.chosen = chosen;
        entry.run_approvals = run_approvals;
        entry.stop = self.read_stop(session);
        self.sessions.insert(session, entry);
        true
    }

    fn catalog(&mut self, path: &str) {
        if self.cataloged.insert(path.to_owned()) {
            let load = super::catalog::Load::unless_listed(path);
            let _ = self.setup.catalog.send(load);
        }
    }

    fn project(&mut self, mut row: ProjectRow, worktrees: Vec<WorktreeRow>) {
        // The catalog read it before a move it may not see; the profile
        // stored now is the one to publish.
        match self.setup.db.query_row(
            "SELECT profile_id FROM projects WHERE project_id = ?1",
            [&row.id.0],
            |r| r.get(0),
        ) {
            Ok(profile) => row.profile = profile,
            Err(e) => eprintln!("chasmd: cannot read project {}'s profile: {e}", row.id.0),
        }
        if let Some(shared) = self.setup.shared.upgrade()
            && row.kind.is_git()
        {
            let listed: Vec<_> = (worktrees.iter())
                .map(|w| (w.path.clone(), w.branch.clone()))
                .collect();
            crate::merge_removal::listed(&shared, &row.id, listed);
        }
        let old_row = self.index.projects.get(&row.id).cloned();
        let old_paths: BTreeSet<String> = (self.index.worktrees.keys())
            .filter(|(p, _)| *p == row.id)
            .map(|(_, path)| path.clone())
            .collect();
        let mut ops = Vec::new();
        if old_row.as_ref() != Some(&row) {
            self.index.projects.insert(row.id.clone(), row.clone());
            ops.push(Op::Upsert(Box::new(Row::Project(row.clone()))));
        }
        let fresh: BTreeMap<_, _> = worktrees
            .into_iter()
            .map(|w| ((w.project.clone(), w.path.clone()), w))
            .collect();
        let gone: Vec<_> = self
            .index
            .worktrees
            .keys()
            .filter(|(p, _)| *p == row.id)
            .filter(|k| !fresh.contains_key(*k))
            .cloned()
            .collect();
        for key in gone {
            self.index.worktrees.remove(&key);
            ops.push(Op::Remove(Key::Worktree {
                project: key.0,
                path: key.1,
            }));
        }
        // A reload reads no diff stats. The last one stands until the
        // catalog reads the next, unless its worktree or base moved.
        let main_head = |w: &WorktreeRow| (w.main && w.project == row.id).then(|| w.head.clone());
        let same_main =
            fresh.values().find_map(main_head) == self.index.worktrees.values().find_map(main_head);
        let moved_bases: BTreeSet<_> = fresh
            .iter()
            .filter(|(key, w)| {
                self.index
                    .worktrees
                    .get(*key)
                    .is_none_or(|old| old.head != w.head || old.branch != w.branch)
            })
            .filter_map(|(_, w)| w.branch.clone())
            .collect();
        for (key, mut worktree) in fresh {
            let old = self.index.worktrees.get(&key);
            // Nor pull requests: the last stands while the branch does.
            if let Some(old) = old
                && old.branch == worktree.branch
            {
                worktree.pr.clone_from(&old.pr);
            }
            // Nor bases, read with the diffs, while the branch stands.
            if let Some(old) = old
                && old.branch == worktree.branch
                && worktree.base.is_none()
            {
                worktree.base.clone_from(&old.base);
            }
            if worktree.diff.is_none()
                && let Some(old) = old
                && old.branch == worktree.branch
                && old.head == worktree.head
                && old.prunable == worktree.prunable
                && (worktree.main
                    || match &worktree.base {
                        Some(base) => !moved_bases.contains(base),
                        None => same_main,
                    })
            {
                worktree.diff = old.diff;
                worktree.uncommitted = old.uncommitted;
                worktree.commits = old.commits;
            }
            if old != Some(&worktree) {
                self.index.worktrees.insert(key, worktree.clone());
                ops.push(Op::Upsert(Box::new(Row::Worktree(worktree))));
            }
        }
        // Sessions in its worktrees now belong to it, in the same delta.
        // Which project holds a session changes only in a worktree that
        // came or went, or in any of them if what its worktrees hold, or
        // whose Home it is, changed: a row read since may have said so.
        let new_paths: BTreeSet<String> = (self.index.worktrees.keys())
            .filter(|(p, _)| *p == row.id)
            .map(|(_, path)| path.clone())
            .collect();
        let old = self
            .listed
            .insert(row.id.clone(), (row.kind, row.profile.clone()));
        let moved: Vec<&String> = match &old {
            Some((kind, profile)) if *kind == row.kind && *profile == row.profile => {
                old_paths.symmetric_difference(&new_paths).collect()
            }
            _ => old_paths.union(&new_paths).collect(),
        };
        let kinds = [Some(row.kind), old.map(|(kind, _)| kind)];
        let mut ids = self.held(kinds.into_iter().flatten(), moved);
        // Their defaults may follow edits of their harness's settings,
        // which aren't watched.
        ids.extend(self.new_sessions());
        ops.extend(ids.into_iter().filter_map(|id| self.summarize(id)));
        self.push(ops);
    }

    /// The sessions a worktree at one of `paths` of a project of one of
    /// `kinds` holds.
    fn held<'a>(
        &self,
        kinds: impl Iterator<Item = ProjectKind> + Clone,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> BTreeSet<SessionId> {
        let paths: Vec<&Path> = paths.into_iter().map(Path::new).collect();
        (self.sessions.iter())
            .filter(|(_, e)| {
                (kinds.clone())
                    .any(|kind| (paths.iter()).any(|p| crate::folder::holds(kind, p, &e.real_cwd)))
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// The sessions that haven't run, whose model and settings shown are
    /// their harness's and profile's defaults.
    fn new_sessions(&self) -> Vec<SessionId> {
        (self.sessions.iter())
            .filter(|(_, e)| e.facts.status == (SessionStatus::New {}))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Rebuilds the rows of the sessions that haven't run: their defaults
    /// may have changed.
    fn republish_new_sessions(&mut self) {
        let ops = (self.new_sessions().into_iter())
            .filter_map(|id| self.summarize(id))
            .collect();
        self.push(ops);
    }

    /// Stores project `row` read again; with the ops of the sessions now
    /// held by another project if what its worktrees hold, or whose Home
    /// it is, changed. None if it is unchanged or unknown.
    fn reread_project(&mut self, mut row: ProjectRow) -> Option<Vec<Op>> {
        let known = self.index.projects.get_mut(&row.id)?;
        row.former.clone_from(&known.former);
        if *known == row {
            return None;
        }
        let old = std::mem::replace(known, row.clone());
        let mut ops = vec![Op::Upsert(Box::new(Row::Project(row.clone())))];
        if old.kind != row.kind || old.profile != row.profile {
            self.listed
                .insert(row.id.clone(), (row.kind, row.profile.clone()));
            let paths: Vec<String> = (self.index.worktrees.keys())
                .filter(|(p, _)| *p == row.id)
                .map(|(_, path)| path.clone())
                .collect();
            let ids = self.held([old.kind, row.kind].into_iter(), &paths);
            ops.extend(ids.into_iter().filter_map(|id| self.summarize(id)));
        }
        Some(ops)
    }

    fn diffs(&mut self, project: ProjectId, diffs: Vec<WorktreeDiffs>) {
        let mut ops = Vec::new();
        for new in diffs {
            if let Some(worktree) = self.index.worktrees.get_mut(&(project.clone(), new.path))
                && (worktree.diff != new.diff
                    || worktree.uncommitted != new.uncommitted
                    || worktree.commits != new.commits
                    || worktree.base != new.base)
            {
                worktree.diff = new.diff;
                worktree.uncommitted = new.uncommitted;
                worktree.commits = new.commits;
                worktree.base = new.base;
                ops.push(Op::Upsert(Box::new(Row::Worktree(worktree.clone()))));
            }
        }
        self.push(ops);
    }

    fn prs(&mut self, project: ProjectId, prs: Vec<(String, Option<String>, Option<PullRequest>)>) {
        let mut ops = Vec::new();
        let shared = self.setup.shared.upgrade();
        for (path, branch, pr) in prs {
            if let Some(worktree) = self.index.worktrees.get_mut(&(project.clone(), path))
                && worktree.branch == branch
            {
                if let (Some(shared), Some(branch), Some(pr), false) =
                    (&shared, &branch, &pr, worktree.main)
                {
                    crate::merge_removal::observed(shared, &project, &worktree.path, branch, pr);
                }
                if worktree.pr != pr {
                    worktree.pr = pr;
                    ops.push(Op::Upsert(Box::new(Row::Worktree(worktree.clone()))));
                }
            }
        }
        self.push(ops);
    }

    /// Has merge removal see the open pull requests of `worktree.remove_on_merge`'s
    /// projects again, as after it changed.
    fn rearm(&mut self) {
        let Some(shared) = self.setup.shared.upgrade() else {
            return;
        };
        for w in self.index.worktrees.values() {
            if let (Some(branch), Some(pr), false) = (&w.branch, &w.pr, w.main) {
                crate::merge_removal::observed(&shared, &w.project, &w.path, branch, pr);
            }
        }
    }

    /// The worktree that holds `cwd`: the longest worktree path it is in,
    /// a folder project's only if `cwd` is its folder. Of each profile's
    /// Home, that of `profile`.
    fn worktree_of(&self, cwd: &Path, profile: &str) -> Option<WorktreeRef> {
        let worktrees = (self.index.worktrees.values())
            .filter_map(|w| Some((w, self.index.projects.get(&w.project)?)))
            .filter(|(_, p)| p.kind != ProjectKind::Home || p.profile.as_deref() == Some(profile))
            .map(|(w, p)| (p.kind, Path::new(&w.path), w));
        crate::folder::owner(worktrees, cwd).map(|w| WorktreeRef {
            project: w.project.clone(),
            path: w.path.clone(),
        })
    }

    /// Has the sessions whose catching up failed, and whose wait is over,
    /// caught up again.
    fn retry_catch_up(&mut self) {
        let now = Instant::now();
        for (id, (at, _)) in &mut self.catch_up_retry {
            if at.is_some_and(|at| at <= now) {
                *at = None;
                self.stale.push(*id);
            }
        }
        self.catch_up();
    }

    /// Has actors decode, one at a time, the sessions whose index facts
    /// came from a checkpoint short of their current run's end. Each
    /// reports its facts when done; one that fails is tried again later.
    fn catch_up(&mut self) {
        let stale = std::mem::take(&mut self.stale);
        if stale.is_empty() {
            return;
        }
        self.attention.seed(stale.iter().copied());
        let shared = self.setup.shared.clone();
        let batch = stale.clone();
        let spawned = std::thread::Builder::new()
            .name("chasmd-catch-up".into())
            .spawn(move || {
                for session in batch {
                    let Some(shared) = shared.upgrade() else {
                        return;
                    };
                    match shared.engine().catch_up(&session.to_string()) {
                        Ok(()) => shared.publish(GlobalMsg::CaughtUp(session)),
                        Err(e) => {
                            eprintln!("chasmd: cannot catch up session {session}: {e}");
                            shared.publish(GlobalMsg::CatchUpFailed(session));
                        }
                    }
                }
            });
        if let Err(e) = spawned {
            eprintln!("chasmd: cannot catch up sessions: {e}");
            for session in stale {
                self.catch_up_failed(session);
            }
        }
    }

    /// Has session `session`, whose catching up failed, tried again after
    /// a wait twice as long as the last.
    fn catch_up_failed(&mut self, session: SessionId) {
        // Its facts stay short of whole: they wake nothing and raise
        // nothing until it is caught up.
        if self.sessions.contains_key(&session) {
            let entry = (self.catch_up_retry.entry(session)).or_insert((None, CATCH_UP_RETRY));
            entry.0 = Some(Instant::now() + entry.1);
            entry.1 = (entry.1 * 2).min(CATCH_UP_RETRY_MAX);
        }
    }

    /// Republishes the sessions with a cause that lapsed, such as a rate
    /// limit at its reset time.
    fn lapse_attention(&mut self) {
        for id in self.attention.lapsed(now_ms()) {
            self.publish_session(id);
        }
    }

    fn publish_session(&mut self, id: SessionId) {
        let ops = self.summarize(id).into_iter().collect();
        self.push(ops);
    }

    /// What session `id` starts with where nothing chooses: its
    /// harness's settings as read now, and the effort its agent said it
    /// starts on while listing its commands.
    fn start_defaults(&self, id: SessionId) -> Option<StartDefaults> {
        let entry = self.sessions.get(&id)?;
        let cwd = Path::new(&entry.cwd);
        let config = self.setup.settings.config();
        let profile = crate::profile::of_session(&self.setup.db, &config, &id.to_string())
            .inspect_err(|e| eprintln!("chasmd: session {id}: {e}"))
            .ok()?;
        // Where Claude run there last said it keeps its settings, without
        // profiles; a profile's Claude keeps them in its own.
        let claude_config = (entry.harness == Harness::Claude && !profile.is_configured())
            .then(|| crate::claude_jsonl::reported_for(&self.setup.db, cwd))
            .and_then(|found| {
                found
                    .inspect_err(|e| eprintln!("chasmd: cannot read Claude's config dirs: {e}"))
                    .ok()
                    .flatten()
            });
        let mut defaults = crate::harness::defaults::of_session(
            &profile,
            entry.harness,
            cwd,
            entry.chosen.model.as_deref(),
            claude_config,
        );
        let model = (entry.chosen.model.as_deref()).or(defaults.model.as_ref().map(Preset::value));
        let (listed, asked) = self
            .setup
            .shared
            .upgrade()
            .map_or_else(Default::default, |shared| {
                shared
                    .engine()
                    .slash()
                    .start_model(entry.harness, cwd, &profile, model)
            });
        defaults.listed_model = listed;
        defaults.effort = start_effort(entry.harness, defaults.effort, asked);
        Some(defaults)
    }

    /// Updates the session's summary row; the op to publish if it changed.
    fn summarize(&mut self, id: SessionId) -> Option<Op> {
        let now = now_ms();
        let entry = &self.sessions[&id];
        let worktree = self.worktree_of(&entry.real_cwd, &entry.profile);
        let entry = self.sessions.get_mut(&id).expect("tracked");
        self.attention.reconcile(
            id,
            now,
            &entry.facts,
            &mut entry.disposition,
            &self.setup.db,
            recovered(&self.setup.shared),
        );
        let entry = self.sessions.get_mut(&id).expect("tracked");
        let quiet = entry.disposition.set_aside() || entry.side_chat_of.is_some();
        self.attention
            .track(id, &entry.facts, quiet, now, recovered(&self.setup.shared));
        self.attention
            .schedule(id, &entry.facts, entry.disposition.snooze.as_ref(), now);
        // Until it runs and its agent reports its own; read each time
        // the row is built, so it follows edits of the harness's settings.
        // One that ran keeps its effort, which its agent may not report.
        let defaults = match entry.facts.status {
            SessionStatus::New {} => {
                let defaults = self.start_defaults(id);
                let entry = self.sessions.get_mut(&id).expect("tracked");
                entry.start_effort = defaults.as_ref().and_then(|d| d.effort.clone());
                defaults
            }
            _ => (entry.start_effort.clone()).map(|effort| StartDefaults {
                effort: Some(effort),
                ..StartDefaults::default()
            }),
        };
        let title = self.shown_title(id);
        let entry = self.sessions.get_mut(&id).expect("tracked");
        let summary = SessionSummary {
            id,
            harness: entry.harness,
            approvals: entry.approvals,
            model: entry.chosen.model.clone(),
            mode: entry.chosen.mode,
            effort: entry.chosen.effort.clone(),
            defaults,
            run_approvals: entry
                .run_approvals
                .filter(|_| entry.harness.approvals_require_restart()),
            cwd: entry.cwd.clone(),
            parent: entry.parent,
            side_chat_of: entry.side_chat_of,
            project: worktree.as_ref().map(|w| w.project.clone()),
            worktree,
            profile: entry.profile.clone(),
            title,
            status: entry.facts.status.clone(),
            clock: entry.facts.clock,
            effective_attention: entry.facts.effective_at(now).filter(|_| !quiet).cloned(),
            unseen: entry.facts.unseen,
            completed: entry.facts.completed,
            disposition: entry.disposition.disposition(),
            stop: entry.stop.clone(),
            draft_preview: entry.facts.draft_preview.clone(),
            queued: entry.facts.queued,
            background: entry.facts.background.clone(),
            subagents: entry.facts.subagents.clone(),
            open_request: entry.facts.open_request.clone(),
            open_request_ids: entry.facts.open_request_ids.clone(),
            created_ms: entry.created_ms,
            last_activity_ms: entry.facts.last_activity_ms.max(entry.created_ms),
        };
        let old = self.index.sessions.get(&id);
        if old == Some(&summary) {
            return None;
        }
        if old.is_some_and(|old| old.title != summary.title) {
            self.mentioning.extend(self.mentioning(id));
        }
        if summary.status == (SessionStatus::Working {}) {
            self.working.insert(id);
        } else {
            self.working.remove(&id);
        }
        self.index.sessions.insert(id, summary.clone());
        Some(Op::Upsert(Box::new(Row::Session(summary))))
    }

    /// Session `id`'s title as its row shows it: its own
    /// ([`SessionFacts::display_title`]), each session it mentions named
    /// by that session's own title, so it reads as typed and follows a
    /// rename. The mentioned title's mentions are named by their IDs.
    fn shown_title(&self, id: SessionId) -> Option<String> {
        let title = self.sessions.get(&id)?.facts.display_title()?;
        Some(chasm_model::with_session_titles(&title, |other| {
            let title = self.sessions.get(&other)?.facts.display_title()?;
            Some(chasm_model::with_session_titles(&title, |_| None))
        }))
    }

    /// The sessions whose own title mentions session `id`.
    fn mentioning(&self, id: SessionId) -> Vec<SessionId> {
        (self.sessions.iter())
            .filter(|(_, e)| {
                (e.facts.display_title()).is_some_and(|t| {
                    chasm_model::session_mentions(&t)
                        .iter()
                        .any(|(_, m)| *m == id)
                })
            })
            .map(|(other, _)| *other)
            .collect()
    }

    /// Session `id`'s stop that hasn't completed, if it has one.
    fn read_stop(&self, id: SessionId) -> Option<RunStop> {
        crate::stop::pending(&self.setup.db, &id.to_string())
            .inspect_err(|e| eprintln!("chasmd: cannot read session {id}'s stop: {e}"))
            .ok()
            .flatten()
    }

    /// Reads session `id`'s disposition, stop and titles again, after an
    /// action, and publishes its row. The facts it has are as new as those the
    /// action decided on, so a cause in them the snooze's baseline lacks
    /// is new.
    fn reload_disposition(&mut self, id: SessionId) {
        if !self.sessions.contains_key(&id) {
            return;
        }
        let session = id.to_string();
        // Unread, the row keeps what it shows.
        let stop = crate::stop::pending(&self.setup.db, &session)
            .inspect_err(|e| eprintln!("chasmd: cannot read session {id}'s stop: {e}"));
        let read = disposition::read(&self.setup.db, &session)
            .inspect_err(|e| eprintln!("chasmd: cannot read session {id}'s disposition: {e}"));
        let titles = crate::command::titles(&self.setup.db, &session)
            .inspect_err(|e| eprintln!("chasmd: cannot read session {id}'s titles: {e}"));
        let entry = self.sessions.get_mut(&id).expect("tracked");
        if let Ok(titles) = titles {
            entry.facts.renamed = titles.renamed;
            entry.facts.generated_title = titles.generated;
        }
        if let Ok(stop) = stop {
            entry.stop = stop;
        }
        if let Ok(d) = read {
            entry.disposition = d;
            self.attention
                .disposition_read(id, entry.snooze().is_some());
        }
        self.publish_session(id);
    }

    fn update_phase(&mut self) {
        // Recovery's facts are whole: they may wake snoozes.
        let sessions = &self.sessions;
        let woken = self.attention.recheck(recovered(&self.setup.shared), |id| {
            sessions[&id].snooze().is_some()
        });
        for id in woken {
            self.publish_session(id);
        }
        let phase = self.phase();
        if self.index.phase.as_ref() == Some(&phase) {
            return;
        }
        let ready = matches!(phase, DaemonPhase::Ready {});
        self.index.phase = Some(phase);
        self.push_daemon();
        if ready {
            self.broadcast(ServerMsg::DaemonReady {});
        }
    }

    /// The profiles, or a project's, changed: reads the projects' and
    /// sessions' profiles again and sends every Index subscription a whole
    /// new snapshot, the rows of profiles config.yaml no longer sets gone
    /// and those it sets again back.
    fn reprofile(&mut self) {
        self.index.known = crate::ownership::known(&self.setup.settings.config());
        match projects(&self.setup.db) {
            // The snapshot below carries the new rows.
            Ok(rows) => {
                for row in rows {
                    let _ = self.reread_project(row);
                }
            }
            Err(e) => eprintln!("chasmd: cannot read projects: {e}"),
        }
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        for id in ids {
            match session_profile(&self.setup.db, &id.to_string()) {
                Ok(profile) if profile != self.sessions[&id].profile => {
                    self.sessions.get_mut(&id).expect("tracked").profile = profile;
                    // The snapshot below carries the new summary.
                    let _ = self.summarize(id);
                }
                // Its profile's defaults may have changed.
                Ok(_) if self.sessions[&id].facts.status == (SessionStatus::New {}) => {
                    let _ = self.summarize(id);
                }
                Ok(_) => {}
                Err(e) => eprintln!("chasmd: cannot read session {id}'s profile: {e}"),
            }
        }
        let snapshot = self.index.snapshot();
        self.subs
            .retain(|(conn, sub)| conn.push_snapshot(*sub, snapshot.clone()));
        // The attention edges its rows queued.
        self.push(Vec::new());
        // Profile settings (claude_dir, agy, env) may have changed.
        self.point_usage_poll();
    }

    fn push_daemon(&mut self) {
        let row = self
            .index
            .daemon()
            .map(|d| Op::Upsert(Box::new(Row::Daemon(d))));
        self.push(row.into_iter().collect());
    }

    /// Takes each harness's newest plan usage among what the active
    /// profile's sessions reported and what the poller read for its
    /// account, by when it was observed, and publishes the daemon row if
    /// that changed. Another profile's account has its own usage.
    fn update_usage(&mut self) {
        let active = &self.published.profile;
        let mut newest: BTreeMap<Harness, &chasm_model::PlanUsage> = BTreeMap::new();
        let reported = (self.sessions.values())
            .filter(|entry| entry.profile == *active)
            .filter_map(|entry| Some((entry.harness, entry.facts.plan_usage.as_ref()?)));
        let polled = (self.polled.iter())
            .filter(|((profile, _), _)| profile == active)
            .map(|((_, harness), usage)| (*harness, usage));
        for (harness, usage) in reported.chain(polled) {
            let slot = newest.entry(harness).or_insert(usage);
            if usage.at_ms > slot.at_ms {
                *slot = usage;
            }
        }
        let usage: Vec<HarnessUsage> = (newest.into_iter())
            .map(|(harness, usage)| HarnessUsage {
                harness,
                usage: usage.clone(),
            })
            .collect();
        if usage != self.index.usage {
            self.index.usage = usage;
            self.push_daemon();
        }
    }

    /// Publishes `ops`, then the attention edges waiting for them.
    fn push(&mut self, mut ops: Vec<Op>) {
        // Each title shown names mentioned sessions by their own titles,
        // which don't depend on it, so this ends.
        while let Some(id) = self.mentioning.pop_first() {
            if self.sessions.contains_key(&id) {
                ops.extend(self.summarize(id));
            }
        }
        if !ops.is_empty() {
            let index = &self.index;
            let ops: Vec<Op> = ops.into_iter().map(|op| index.op(op)).collect();
            self.subs.retain(|(conn, sub)| {
                conn.push_ops(*sub, ops.clone(), || index.snapshot())
                    .is_some()
            });
        }
        for edge in self.attention.take_edges() {
            self.broadcast(edge);
        }
    }

    fn open_browser(&self, open: chasm_protocol::OpenBrowser) -> Result<(), &'static str> {
        let app = self.app_for(open.session)?;
        if !app.push_global(ServerMsg::OpenBrowser(open)) {
            return Err("the chasm app disconnected");
        }
        Ok(())
    }

    /// The app that shows `session`'s browser: the channel's, when the
    /// session is a main chat it can show.
    fn app_for(&self, session: SessionId) -> Result<&Arc<Conn>, &'static str> {
        let session = self
            .index
            .sessions
            .get(&session)
            .ok_or("unknown browser session")?;
        if session.side_chat_of.is_some()
            || matches!(
                session.disposition,
                Some(chasm_protocol::Disposition::Archived { .. })
            )
            || !self.index.known.contains(&session.profile)
        {
            return Err("the session has no available main chat");
        }
        self.welcomed
            .values()
            .find(|c| c.is_app() && !c.is_closed())
            .ok_or("open the chasm app on this channel first")
    }

    fn broadcast(&mut self, msg: ServerMsg) {
        self.welcomed
            .retain(|_, conn| conn.push_global(msg.clone()));
    }
}

/// Reads when the startup scan finished from chasmd, if it is still up.
fn recovered(shared: &Weak<Shared>) -> impl FnOnce() -> Option<i64> + '_ {
    move || shared.upgrade().and_then(|s| s.recovered_at())
}

/// A session's live state as of its last checkpoint, with its current
/// run's recorded end folded in, for a session no actor has reported on;
/// and whether the checkpoint fell short of that end or couldn't be read,
/// so that only an actor decoding the run's evidence knows its facts for
/// sure. Short of the end, a turn the checkpoint shows running may have
/// finished in the evidence after it, so it isn't taken as cut off.
fn cold_live(
    db: &Connection,
    cache: &Connection,
    id: SessionId,
    harness: Harness,
    run: &str,
) -> (LiveState, bool, i64) {
    let session = &id.to_string();
    let driver = crate::harness::driver(harness);
    let restored = match cache::checkpoint(cache, session) {
        Ok(Some(c)) => Projector::restore(driver, &c.state).ok(),
        Ok(None) => Some(Projector::new(driver)),
        Err(_) => None,
    };
    let readable = restored.is_some();
    let mut projector = restored.unwrap_or_else(|| Projector::new(driver));
    let (Some(seq), Ok(Some(end))) = (parse_run(run), seal::ended(db, session, run)) else {
        return (
            projector.live().clone(),
            !readable,
            projector.last_activity_ms(),
        );
    };
    let cursor = projector.cursor();
    if cursor.run > Some(seq) || (cursor.run == Some(seq) && cursor.ended) {
        return (
            projector.live().clone(),
            false,
            projector.last_activity_ms(),
        );
    }
    let ended_ms = seal::ended_ms(db, session, run).ok().flatten().unwrap_or(0);
    if cursor.run < Some(seq) {
        projector.begin_run(seq);
    }
    let by_chasm = seal::stopped_by_chasm(db, session, run).ok().flatten();
    let detail = seal::detail(db, session, run).ok().flatten();
    let outcome = crate::session::outcome(end, by_chasm, detail);
    projector.end(outcome, ended_ms);
    let mut live = projector.live().clone();
    // What was open at the checkpoint may have finished in the tail not
    // projected yet, so nothing is known to be cut.
    if let chasm_model::RunState::Ended {
        cut_turn,
        cut_tasks,
        ..
    } = &mut live.run
    {
        *cut_turn = None;
        *cut_tasks = false;
    }
    (live, true, projector.last_activity_ms())
}

/// The columns of `projects` [`project_row`] reads, in its order.
pub(crate) const PROJECT_COLUMNS: &str =
    "project_id, name, root, common_git_dir, last_harness, profile_id, kind";

/// The effort a session starts on: what the harness's settings name,
/// `read`, and what the agent answered of its own, `asked`, while it
/// listed its commands. Claude's answer counts everything its settings
/// say and more, its organization's limits and its model's default, so
/// it leads; another agent's only gives the model's default.
fn start_effort(harness: Harness, read: Option<Preset>, asked: Option<String>) -> Option<Preset> {
    match (read, asked) {
        (Some(Preset::Set { .. }), Some(value)) if harness == Harness::Claude => {
            Some(Preset::Set { value })
        }
        (read @ Some(Preset::Set { .. }), _) | (read, None) => read,
        (_, Some(value)) => Some(Preset::Fallback { value }),
    }
}

/// A project's row, from a query of [`PROJECT_COLUMNS`].
pub(crate) fn project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRow> {
    Ok(ProjectRow {
        former: Vec::new(),
        id: ProjectId(r.get(0)?),
        kind: crate::folder::kind_of(&r.get::<_, String>(6)?),
        name: r.get(1)?,
        root: r.get(2)?,
        common_git_dir: r.get(3)?,
        last_harness: last_harness(r, 4)?,
        profile: r.get(5)?,
    })
}

/// Every registered project.
pub fn projects(db: &Connection) -> rusqlite::Result<Vec<ProjectRow>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY created_at"
    ))?;
    stmt.query_map([], project_row)?.collect()
}

/// Column `idx` of `row`, a `projects.last_harness`.
pub(crate) fn last_harness(
    row: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<Harness>> {
    Ok(row
        .get::<_, Option<String>>(idx)?
        .and_then(|name| Harness::parse(&name)))
}

/// Column `idx` of `row`, a `sessions.ask_approvals`.
fn approvals(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<ApprovalMode> {
    Ok(if row.get(idx)? {
        ApprovalMode::Ask
    } else {
        ApprovalMode::Skip
    })
}

/// What the user chose for a session's next turns: `sessions.model`,
/// and `mode` and `effort` while still to be given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Chosen {
    model: Option<String>,
    mode: Option<AgentMode>,
    effort: Option<String>,
}

/// Columns `model`, `mode` and `effort` of `row`. A mode chasm doesn't
/// know is none.
fn chosen(
    row: &rusqlite::Row<'_>,
    model: usize,
    mode: usize,
    effort: usize,
) -> rusqlite::Result<Chosen> {
    let mode: Option<String> = row.get(mode)?;
    Ok(Chosen {
        model: row.get(model)?,
        mode: mode.as_deref().and_then(AgentMode::parse),
        effort: row.get(effort)?,
    })
}

/// Columns `ran` and `ask` of `row`, `sessions.run_ask_approvals` and
/// `sessions.ask_approvals`: the mode the current run was launched with,
/// if it isn't the session's.
fn run_approvals(
    row: &rusqlite::Row<'_>,
    ask: usize,
    ran: usize,
) -> rusqlite::Result<Option<ApprovalMode>> {
    let ask: bool = row.get(ask)?;
    let ran: Option<bool> = row.get(ran)?;
    Ok(ran.filter(|ran| *ran != ask).map(|ran| match ran {
        true => ApprovalMode::Ask,
        false => ApprovalMode::Skip,
    }))
}

/// The profiles config.yaml sets, with whether each can start each
/// harness's agents.
fn profiles(config: &chasm_config::Config) -> Vec<ProfileRow> {
    let Some(profiles) = &config.profiles else {
        return Vec::new();
    };
    (profiles.iter())
        .map(|p| ProfileRow {
            id: p.id.clone(),
            label: p.label.clone(),
            color: p.color.clone(),
            roots: (p.roots.iter())
                .map(|r| r.to_string_lossy().into_owned())
                .collect(),
            default: p.default,
            harnesses: harness_rows(crate::profile::Profile::resolve(config, &p.id)),
        })
        .collect()
}

/// Whether chasmd can start each harness's agents in the default profile.
fn harnesses(config: &chasm_config::Config) -> Vec<HarnessRow> {
    harness_rows(crate::profile::Profile::default_of(config))
}

/// Whether chasmd can start each harness's agents in `profile`.
fn harness_rows(profile: Result<crate::profile::Profile, String>) -> Vec<HarnessRow> {
    Harness::ALL
        .into_iter()
        .map(|harness| HarnessRow {
            harness,
            availability: match &profile {
                Ok(profile) => crate::harness::availability(harness, profile),
                Err(_) => chasm_protocol::Availability::Missing {
                    path: String::new(),
                },
            },
        })
        .collect()
}

/// The profile whose session `session` is.
fn session_profile(db: &Connection, session: &str) -> rusqlite::Result<String> {
    db.query_row(
        "SELECT profile_id FROM sessions WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )
}
