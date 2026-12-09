//! The global actor: owns the `Index` and `Workspace` topics, welcomes
//! connections and broadcasts connection-wide messages.
//!
//! Index rows are whole records, published only when they differ from what
//! was published last. Session rows combine the `sessions` table with the
//! [`SessionFacts`] each session actor reports when they change, which they
//! don't while text streams; sessions without a running actor start from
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
//! A snoozed or settled session's row shows no attention and raises no
//! edges: what it showed clears when it is set aside, and what comes into
//! force meanwhile is known, so waking or restoring raises nothing old. The actor ends a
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
//! Terminal rows come from the `terminals` table, whose open terminals
//! they are: reread on [`GlobalMsg::Terminal`], which an action that
//! creates, advances or closes one sends before its `Ack`, or, for an
//! action that closes panes, dropped on [`GlobalMsg::ClosedTerminals`]. Their
//! lifecycle follows the states recovery and the launch path give their
//! current run, and their display metadata the `Meta` chasmd's controller
//! connection reports, both keyed by terminal and run, so what an earlier
//! run reports late changes nothing. Metadata waits in a [`MetaInbox`],
//! folded per run, so a flood of it queues one message per run here, and
//! it reaches subscribers at most
//! once per [`META_INTERVAL`] per terminal, activity alone once per
//! [`ACTIVITY_STEP_MS`]. Bells and command ends are counts within the run,
//! never replayed: a chasmd that starts again starts from what the shim
//! reports, and a snapshot is a baseline.
//!
//! A terminal row's directory is the last its current run reported, as
//! recorded in `terminal_runs`, so it outlives the run and chasmd. A
//! reported directory reaches the row once recorded, which happens at most
//! once per [`META_INTERVAL`] per terminal and only when it changed, and
//! at once when the run ends or is superseded. A closed terminal's
//! directories aren't recorded. Its last activity is recorded there each
//! time a row with a newer one is published, so a chasmd that starts again
//! orders terminals as before.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use chasm_history::index::INDEX_FILE;
use chasm_model::{
    ActionId, AgentMode, ApprovalMode, Harness, InstanceId, LiveState, RunSeq, SessionId,
    TerminalId,
};
use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{
    AppConfig, AttentionRank, CommandEnd, DaemonPhase, DaemonRow, DiffStat, EffectiveAttention,
    HarnessRow, HarnessUsage, Key, Op, ProfileRow, ProjectId, ProjectRow, PullRequest, Row,
    RunStop, ServerMsg, SessionStatus, SessionSummary, SubId, TerminalCommand, TerminalKind,
    TerminalLifecycle, TerminalRow, Topic, TopicSnapshot, WorktreeOpRow, WorktreeRef, WorktreeRow,
};
use chasm_shim_protocol::Meta;
use rusqlite::{Connection, OptionalExtension};

use super::SessionFacts;
use super::out::{Conn, ConnId};
use crate::ctl::RunState;
use crate::outbox::IntentId;
use crate::projector::Projector;
use crate::recovery::InterruptReason;
use crate::source::parse_run;
use crate::{Shared, cache, disposition, now_ms, seal};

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

/// How often the daemon phase is looked at between nudges.
const PHASE_POLL: Duration = Duration::from_millis(250);
/// The least time between two metadata changes of one terminal reaching
/// subscribers; lifecycle changes go at once.
const META_INTERVAL: Duration = Duration::from_millis(250);
/// How long after failing to store a wake it is tried again.
const WAKE_RETRY_MS: i64 = 1_000;
/// The least rise of a terminal's activity time worth publishing alone.
const ACTIVITY_STEP_MS: i64 = 5_000;

pub enum GlobalMsg {
    /// Queues `Welcome` with the current phase and starts broadcasting to
    /// `conn`; answers on `done` once queued.
    Welcome {
        conn: Arc<Conn>,
        protocol: u16,
        done: Sender<()>,
    },
    Closed(ConnId),
    /// Sends `msg` to every welcomed connection.
    Broadcast(ServerMsg),
    /// The settings changed: merge removal sees the open pull requests
    /// again.
    Rearm,
    /// A session was created, or its harness or approval mode changed.
    Session(SessionId),
    /// A project's stored row changed: its last harness.
    Projects,
    /// What the daemon row reports of chasmd itself may have changed.
    Daemon,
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
        facts: SessionFacts,
    },
    /// A project was loaded: its row and current worktrees.
    Project {
        row: ProjectRow,
        worktrees: Vec<WorktreeRow>,
    },
    /// A project's worktree diff stats, by worktree path.
    Diffs {
        project: ProjectId,
        diffs: Vec<(String, Option<DiffStat>)>,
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
    /// The daemon phase may have changed.
    Phase,
    /// Answers once every message sent before it is handled.
    Fence(Sender<()>),
    /// Answers who owns which process ([`crate::jobs`]).
    JobOwners(Sender<crate::jobs::Owners>),
    /// A stop of a run of the session was asked for, failed or completed
    /// ([`crate::stop`]).
    Stop(SessionId),
    /// The session's disposition changed other than by an action's `Ack`:
    /// a removal settled it.
    Disposition(SessionId),
    /// Records the directory run `run` of terminal `terminal` last
    /// reported, if it isn't recorded yet, without waiting out
    /// [`META_INTERVAL`]; answers whether nothing is left unrecorded. A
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
}

/// The metadata chasmd's controller connections to PTY runs reported that
/// the actor hasn't taken yet, folded per run.
#[derive(Default)]
pub struct MetaInbox(Mutex<HashMap<(String, String), PendingMeta>>);

#[derive(Default)]
struct PendingMeta {
    title: Option<String>,
    cwd: Option<String>,
    foreground: Option<String>,
    activity: bool,
    bell_seq: u64,
    /// How many commands ended, and the last one's status.
    commands: u64,
    status: Option<i32>,
    /// The last notification a program asked for: its title and body.
    notice: Option<(String, String)>,
}

impl MetaInbox {
    /// Folds in `meta` of run `run` of `terminal`. Returns whether the run
    /// had nothing waiting, so the actor is to be sent
    /// [`GlobalMsg::TerminalMeta`].
    pub fn push(&self, terminal: &str, run: &str, meta: Meta) -> bool {
        self.fold(terminal, run, |pending| match meta {
            Meta::Title(title) => pending.title = Some(title),
            Meta::Cwd(cwd) if crate::terminal::valid_cwd(&cwd) => pending.cwd = Some(cwd),
            Meta::Cwd(_) => {}
            Meta::Fg { name } => pending.foreground = Some(name),
            Meta::Activity { .. } => pending.activity = true,
            Meta::Bell { seq } => pending.bell_seq = pending.bell_seq.max(seq),
            Meta::CommandFinished { status } => {
                pending.commands += 1;
                pending.status = status;
            }
        })
    }

    /// Folds in a notification a program in run `run` of `terminal` asked
    /// for, replacing one still waiting. Returns what [`Self::push`] does.
    pub fn push_notice(&self, terminal: &str, run: &str, title: String, body: String) -> bool {
        self.fold(terminal, run, |pending| {
            pending.notice = Some((title, body));
        })
    }

    fn fold(&self, terminal: &str, run: &str, f: impl FnOnce(&mut PendingMeta)) -> bool {
        let mut inbox = self.0.lock().unwrap();
        let key = (terminal.to_owned(), run.to_owned());
        let first = !inbox.contains_key(&key);
        f(inbox.entry(key).or_default());
        first
    }

    fn take(&self, terminal: &str, run: &str) -> Option<PendingMeta> {
        let key = (terminal.to_owned(), run.to_owned());
        self.0.lock().unwrap().remove(&key)
    }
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
    /// `cwd` with symlinks resolved, as git reports worktree paths.
    real_cwd: PathBuf,
    created_ms: i64,
    facts: SessionFacts,
    /// When the next cause in force lapses, if one is known to.
    lapses_ms: Option<i64>,
    /// The IDs of the causes in force as last published, most pressing
    /// first.
    active: Vec<String>,
    /// The IDs of every cause in force since chasmd started, so that none
    /// is raised twice. Causes in force while snoozed are known too.
    known: HashSet<String>,
    disposition: disposition::Stored,
    /// Its facts are whole and not yet checked for a cause that wakes
    /// the snooze.
    fresh: bool,
    /// Writing a wake failed: it is tried again from then.
    retry_ms: Option<i64>,
    /// A stop of one of its runs that hasn't completed.
    stop: Option<RunStop>,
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
            real_cwd,
            created_ms,
            facts,
            lapses_ms: None,
            active: Vec::new(),
            known: HashSet::new(),
            disposition,
            fresh: false,
            retry_ms: None,
            stop: None,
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
    usage: Vec<HarnessUsage>,
    /// Why the last agent started without chasm's plugin, as published.
    plugin_problem: Option<String>,
    /// The profiles config.yaml sets, whose rows are shown; the rows of
    /// others are kept but not published.
    known: BTreeSet<String>,
}

impl Index {
    fn daemon(&self) -> Option<DaemonRow> {
        Some(DaemonRow {
            phase: self.phase.clone()?,
            harnesses: harnesses(),
            usage: self.usage.clone(),
            plugin_problem: self.plugin_problem.clone(),
            profiles: profiles(),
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
            Row::Project(p) if !self.project_shown(&p.id) => Err(Key::Project { id: p.id }),
            Row::Worktree(w) if !self.project_shown(&w.project) => Err(Key::Worktree {
                project: w.project,
                path: w.path,
            }),
            Row::Session(s) if !self.known.contains(&s.profile) => Err(Key::Session { id: s.id }),
            Row::Session(mut s) => {
                if s.project.as_ref().is_some_and(|p| !self.project_shown(p)) {
                    s.project = None;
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
    sessions: BTreeMap<SessionId, SessionEntry>,
    /// Working directories handed to the catalog.
    cataloged: HashSet<String>,
    /// Open terminals, as folded; their rows in `index` are as published.
    terminals: BTreeMap<TerminalId, TerminalEntry>,
    index: Index,
    /// The `Workspace` topic as published.
    published: WorkspaceState,
    /// Sessions loaded from a checkpoint short of their run's end, until
    /// [`GlobalMsg::CatchUp`].
    stale: Vec<SessionId>,
    /// Sessions being caught up: the causes their facts show were there
    /// before chasmd started, so they come and go without attention edges.
    seeding: HashSet<SessionId>,
    /// No session's cause in force lapses before this.
    next_lapse: Option<i64>,
    /// When the startup scan finished; `None` until it has. Only a cause
    /// that arose after it, in evidence time, is raised: what recovery,
    /// catching up or a rebuilt cache replays arose before.
    live_since: Option<i64>,
    /// Attention edges waiting for the row updates before them to go out.
    edges: Vec<ServerMsg>,
    /// The snoozes recovery's facts may wake were checked once it finished.
    rechecked: bool,
}

/// The `Workspace` topic's state.
#[derive(Clone, Default, PartialEq)]
struct WorkspaceState {
    /// The active profile, whose UI state and selection these are.
    profile: String,
    ui_state: Option<String>,
    config: Option<AppConfig>,
    layouts: BTreeMap<(String, String), WorktreeLayout>,
    selection: Option<WorkspaceSelection>,
}

impl WorkspaceState {
    /// Reads it in one transaction, so it is one committed state, with
    /// `config` as chasmd holds it.
    fn read(db: &Connection, config: Option<AppConfig>) -> rusqlite::Result<Self> {
        let tx = db.unchecked_transaction()?;
        let profile = crate::profile::active(&tx, &crate::profile::current_config())?;
        let state = Self {
            ui_state: crate::layout::ui_state_of(&tx, &profile)?,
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
            config: self.config.clone().map(Box::new),
            profile: Some(self.profile.clone()),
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

struct TerminalEntry {
    row: TerminalRow,
    /// `row` has changes waiting for [`META_INTERVAL`] to pass.
    dirty: bool,
    published: Option<Instant>,
    /// A directory the run reported that differs from `row.cwd` and isn't
    /// recorded yet: `row.cwd` is always recorded.
    pending_cwd: Option<String>,
    /// When the run's directory was last recorded, or recording it failed.
    cwd_written: Option<Instant>,
}

pub fn run(setup: Setup, rx: Receiver<GlobalMsg>) {
    let mut actor = Actor {
        setup,
        welcomed: HashMap::new(),
        subs: Vec::new(),
        workspace: Vec::new(),
        sessions: BTreeMap::new(),
        cataloged: HashSet::new(),
        terminals: BTreeMap::new(),
        index: Index::default(),
        published: WorkspaceState::default(),
        stale: Vec::new(),
        seeding: HashSet::new(),
        next_lapse: None,
        live_since: None,
        edges: Vec::new(),
        rechecked: false,
    };
    actor.index.phase = Some(actor.phase());
    actor.load();
    actor.reload_workspace();
    loop {
        let mut wait = actor.next_flush().map_or(PHASE_POLL, |at| {
            at.saturating_duration_since(Instant::now()).min(PHASE_POLL)
        });
        if let Some(at) = actor.next_lapse {
            let left = u64::try_from(at.saturating_sub(now_ms())).unwrap_or(0);
            wait = wait.min(Duration::from_millis(left));
        }
        match rx.recv_timeout(wait) {
            Ok(msg) => actor.handle(msg),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if actor.setup.shared.strong_count() == 0 {
            return;
        }
        actor.flush_terminals();
        actor.lapse_attention();
        actor.update_phase();
        actor.keep_awake();
    }
}

impl Actor {
    /// Holds the machine awake while a session works, as `power.keep_awake`
    /// says ([`crate::power`]).
    fn keep_awake(&self) {
        let Some(shared) = self.setup.shared.upgrade() else {
            return;
        };
        let setting = shared.settings.config().power.keep_awake;
        let statuses = self.sessions.values().map(|e| &e.facts.status);
        shared.awake.set(crate::power::wanted(setting, statuses));
    }

    /// Reads the `Workspace` topic again and publishes what changed. A
    /// failed read publishes nothing: the next one catches up.
    fn reload_workspace(&mut self) {
        let config = self.setup.shared.upgrade().map(|s| s.settings.app());
        let next = match WorkspaceState::read(&self.setup.db, config) {
            Ok(next) => next,
            Err(e) => return eprintln!("chasmd: cannot read the workspace: {e}"),
        };
        if next == self.published {
            return;
        }
        if next.profile != self.published.profile
            || next.ui_state != self.published.ui_state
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
        self.published = next;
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
        self.index.known = crate::ownership::known(&crate::profile::current_config());
        if let Err(e) = self.load_sessions() {
            eprintln!("chasmd: cannot list sessions for the index: {e}");
        }
        match projects(&self.setup.db) {
            Ok(rows) => {
                for row in rows {
                    let root = row.root.clone();
                    self.index.projects.insert(row.id.clone(), row);
                    // A registered project is read whatever else is listed.
                    if self.cataloged.insert(root.clone()) {
                        let _ = self.setup.catalog.send(super::catalog::Load::path(root));
                    }
                }
            }
            Err(e) => eprintln!("chasmd: cannot list projects: {e}"),
        }
        match crate::worktree::rows(&self.setup.db) {
            Ok(rows) => self.index.worktree_ops = rows.into_iter().map(|r| (r.id, r)).collect(),
            Err(e) => eprintln!("chasmd: cannot list worktree operations: {e}"),
        }
        match open_terminals(&self.setup.db) {
            Ok(rows) => {
                for row in rows {
                    self.index.terminals.insert(row.id, row.clone());
                    self.terminals.insert(row.id, TerminalEntry::new(row));
                }
            }
            Err(e) => eprintln!("chasmd: cannot list terminals: {e}"),
        }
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

    fn load_sessions(&mut self) -> rusqlite::Result<()> {
        let cache = cache::open_reader(&self.setup.cache_path)?;
        let mut stmt = self.setup.db.prepare(&format!(
            "SELECT session_id, cwd, current_run, created_at, harness, ask_approvals, model, \
                 run_ask_approvals, {} FROM sessions ORDER BY session_id",
            pending_choices_sql()
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                crate::harness::column(r, 4)?,
                approvals(r, 5)?,
                chosen(r, 6, 8, 9)?,
                run_approvals(r, 5, 7)?,
            ))
        })?;
        // agy's titles, read once for every agy session.
        let mut agy_titles: Option<HashMap<String, String>> = None;
        // Claude's, as the history index last read them from its
        // transcripts, once for every Claude session.
        let mut claude_titles: Option<HashMap<String, String>> = None;
        for row in rows {
            let (id, cwd, run, created_ms, harness, approvals, chosen, run_approvals) = row?;
            let Ok(session) = id.parse::<SessionId>() else {
                continue;
            };
            // Facts of a run that is over, read to its end, are whole.
            let mut whole = true;
            let mut live = match run {
                Some(run) => {
                    let (live, stale) = cold_live(&self.setup.db, &cache, session, harness, &run);
                    if stale {
                        self.stale.push(session);
                    }
                    whole = !stale && matches!(live.run, chasm_model::RunState::Ended { .. });
                    live
                }
                None => LiveState::default(),
            };
            if harness == Harness::Agy
                && let Some(provider) = &live.provider_session
            {
                let titles = agy_titles.get_or_insert_with(|| {
                    chasm_history::agy::root()
                        .and_then(|root| chasm_history::agy::metadata(&root, None))
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|m| Some((m.native_id, m.title?)))
                        .collect()
                });
                live.title = titles.get(provider).cloned();
            }
            if harness == Harness::Claude
                && let Some(provider) = &live.provider_session
            {
                let titles = claude_titles.get_or_insert_with(|| {
                    let index = self.setup.cache_path.with_file_name(INDEX_FILE);
                    chasm_history::index::Searcher::open(&index)
                        .and_then(|s| s.named_titles(Harness::Claude))
                        .unwrap_or_default()
                });
                live.title = titles.get(provider).cloned();
            }
            let mut facts = SessionFacts::from_live(&session, &live, created_ms);
            // Stopping an agent that was doing nothing isn't activity.
            if let chasm_model::RunState::Ended { at_ms, outcome, .. } = &live.run
                && !matches!(outcome, chasm_model::RunOutcome::IdleStopped {})
            {
                facts.last_activity_ms = facts.last_activity_ms.max(*at_ms);
            }
            let facts = match crate::command::control(&self.setup.db, &id) {
                Ok(control) => facts.with_control(&session, &live, &control),
                Err(e) => {
                    eprintln!("chasmd: session {id}: {e}");
                    facts
                }
            };
            let disposition = disposition::read(&self.setup.db, &id)?;
            let mut entry = SessionEntry::new(harness, cwd, created_ms, facts, disposition);
            entry.profile = session_profile(&self.setup.db, &id)?;
            entry.approvals = approvals;
            entry.chosen = chosen;
            entry.run_approvals = run_approvals;
            entry.fresh = whole;
            entry.stop = crate::stop::pending(&self.setup.db, &id)?;
            self.sessions.insert(session, entry);
        }
        Ok(())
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
            GlobalMsg::Broadcast(msg) => self.broadcast(msg),
            GlobalMsg::Rearm => self.rearm(),
            GlobalMsg::Closed(id) => {
                self.welcomed.remove(&id);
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
            GlobalMsg::Facts { session, mut facts } => {
                match self.sessions.get_mut(&session) {
                    Some(entry) => {
                        // A session actor loaded without new output reports
                        // no time; activity never goes back.
                        facts.last_activity_ms =
                            facts.last_activity_ms.max(entry.facts.last_activity_ms);
                        // Nor does a title the actor couldn't read yet go.
                        if facts.title.is_none() {
                            facts.title.clone_from(&entry.facts.title);
                        }
                        // Even unchanged, they are whole now, which may
                        // wake its snooze.
                        entry.fresh = true;
                        if entry.facts == facts && entry.snooze().is_none() {
                            return;
                        }
                        let usage = entry.facts.plan_usage != facts.plan_usage;
                        entry.facts = facts;
                        if usage {
                            self.update_usage();
                        }
                    }
                    None => {
                        if !self.adopt(session, facts) {
                            return;
                        }
                        self.sessions.get_mut(&session).expect("adopted").fresh = true;
                        self.update_usage();
                    }
                }
                self.publish_session(session);
            }
            GlobalMsg::Project { row, worktrees } => self.project(row, worktrees),
            GlobalMsg::Profiles => self.reprofile(),
            GlobalMsg::Daemon => {
                let problem = crate::plugin::problem();
                if problem != self.index.plugin_problem {
                    self.index.plugin_problem = problem;
                    self.push_daemon();
                }
            }
            GlobalMsg::Projects => match projects(&self.setup.db) {
                Ok(rows) => {
                    let mut ops = Vec::new();
                    for row in rows {
                        if let Some(known) = self.index.projects.get_mut(&row.id)
                            && *known != row
                        {
                            *known = row.clone();
                            ops.push(Op::Upsert(Box::new(Row::Project(row))));
                        }
                    }
                    self.push(ops);
                }
                Err(e) => eprintln!("chasmd: cannot read projects: {e}"),
            },
            GlobalMsg::Diffs { project, diffs } => self.diffs(project, diffs),
            GlobalMsg::Prs { project, prs } => self.prs(project, prs),
            GlobalMsg::Refresh => {
                let roots: Vec<String> = self
                    .index
                    .projects
                    .values()
                    .map(|p| p.root.clone())
                    .collect();
                for root in roots {
                    let _ = self.setup.catalog.send(super::catalog::Load::path(root));
                }
            }
            GlobalMsg::Reload(root) => {
                let _ = self.setup.catalog.send(super::catalog::Load::path(root));
            }
            GlobalMsg::Phase => {}
            GlobalMsg::CatchUp => self.catch_up(),
            GlobalMsg::CaughtUp(session) => {
                self.seeding.remove(&session);
                // Its facts are whole now: a cause that arose while chasmd
                // was down wakes its snooze.
                if self.sessions.contains_key(&session) {
                    self.publish_session(session);
                }
            }
            GlobalMsg::Fence(done) => {
                let _ = done.send(());
            }
            GlobalMsg::JobOwners(reply) => {
                let _ = reply.send(crate::jobs::Owners {
                    sessions: (self.sessions.iter())
                        .map(|(id, e)| (*id, e.real_cwd.clone(), e.facts.turn_since_ms))
                        .collect(),
                    terminals: (self.index.terminals.values())
                        .map(|t| (t.id, t.worktree.clone()))
                        .collect(),
                    worktrees: (self.index.worktrees.values())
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
                let current =
                    |a: &Self| a.terminals.get(&terminal).is_some_and(|e| e.row.run == run);
                if current(self) {
                    self.record_cwd(terminal, true);
                }
                let recorded = !current(self) || self.terminals[&terminal].pending_cwd.is_none();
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
            GlobalMsg::Terminal(id) => self.reload_terminal(id),
            GlobalMsg::ClosedTerminals => self.drop_closed_terminals(),
            GlobalMsg::Discarded => self.drop_discarded_sessions(),
            GlobalMsg::RunState {
                session,
                run,
                state,
                detail,
            } => self.terminal_state(&session, &run, &state, &detail),
            GlobalMsg::TerminalMeta { terminal, run } => self.terminal_meta(&terminal, &run),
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

    /// Reads terminal `id` again: drops its row if it is closed, and starts
    /// it afresh if it is new or has a new run.
    fn reload_terminal(&mut self, id: TerminalId) {
        let row = match terminal_row(&self.setup.db, &id.to_string()) {
            Ok(row) => row,
            Err(e) => return eprintln!("chasmd: cannot read terminal {id}: {e}"),
        };
        let Some(mut row) = row else {
            self.terminals.remove(&id);
            if self.index.terminals.remove(&id).is_some() {
                self.push(vec![Op::Remove(Key::Terminal { id })]);
            }
            return;
        };
        if let Some(entry) = self.terminals.get(&id) {
            if entry.row.run == row.run {
                return;
            }
            // What the run it had last reported is recorded before it goes.
            self.record_cwd(id, true);
            // A new run starts now.
            row.last_activity_ms = row.last_activity_ms.max(now_ms());
        }
        self.terminals.insert(id, TerminalEntry::new(row));
        self.publish_terminal(id);
    }

    fn drop_closed_terminals(&mut self) {
        let open = match open_terminal_ids(&self.setup.db) {
            Ok(open) => open,
            Err(e) => return eprintln!("chasmd: cannot list the open terminals: {e}"),
        };
        let closed: Vec<TerminalId> = self
            .terminals
            .keys()
            .filter(|id| !open.contains(id))
            .copied()
            .collect();
        let mut ops = Vec::new();
        for id in closed {
            self.terminals.remove(&id);
            if self.index.terminals.remove(&id).is_some() {
                ops.push(Op::Remove(Key::Terminal { id }));
            }
        }
        if !ops.is_empty() {
            self.push(ops);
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
            self.seeding.remove(&id);
            self.stale.retain(|s| *s != id);
            if self.index.sessions.remove(&id).is_some() {
                ops.push(Op::Remove(Key::Session { id }));
            }
        }
        if !ops.is_empty() {
            self.push(ops);
        }
    }

    /// The open terminal `session` is, if `run` is its current run.
    fn current(&self, session: &str, run: &str) -> Option<TerminalId> {
        let id = session.parse::<TerminalId>().ok()?;
        let run = parse_run(run)?;
        (self.terminals.get(&id)?.row.run == run).then_some(id)
    }

    fn terminal_state(&mut self, session: &str, run: &str, state: &RunState, detail: &str) {
        let Some(id) = self.current(session, run) else {
            return;
        };
        let entry = self.terminals.get_mut(&id).expect("current");
        let Some(lifecycle) = lifecycle(state, detail) else {
            return;
        };
        let ended = |l: &TerminalLifecycle| {
            matches!(
                l,
                TerminalLifecycle::Exited { .. } | TerminalLifecycle::Failed { .. }
            )
        };
        // How a run ended is decided once.
        if entry.row.lifecycle == lifecycle || ended(&entry.row.lifecycle) {
            return;
        }
        if ended(&lifecycle) {
            entry.row.last_activity_ms = entry.row.last_activity_ms.max(now_ms());
        }
        entry.row.lifecycle = lifecycle;
        if ended(&entry.row.lifecycle) {
            self.record_cwd(id, true);
        }
        self.publish_terminal(id);
    }

    fn terminal_meta(&mut self, terminal: &str, run: &str) {
        let Some(meta) = self.setup.meta.take(terminal, run) else {
            return;
        };
        let Some(id) = self.current(terminal, run) else {
            // A run that ended or was superseded still reported it.
            if let Some(cwd) = meta.cwd
                && let Err(e) = crate::terminal::record_cwd(&self.setup.db, terminal, run, &cwd)
            {
                eprintln!("chasmd: cannot record the directory of terminal {terminal}: {e}");
            }
            return;
        };
        if let Some((title, body)) = meta.notice {
            self.broadcast(ServerMsg::TerminalNotice {
                terminal: id,
                title,
                body,
            });
        }
        let entry = self.terminals.get_mut(&id).expect("current");
        if let Some(cwd) = meta.cwd {
            entry.pending_cwd = (entry.row.cwd.as_ref() != Some(&cwd)).then_some(cwd);
        }
        self.record_cwd(id, false);
        let entry = self.terminals.get_mut(&id).expect("current");
        let row = &mut entry.row;
        let set = |field: &mut Option<String>, value: Option<String>| {
            if let Some(value) = value {
                *field = Some(value).filter(|v| !v.is_empty());
            }
        };
        set(&mut row.title, meta.title);
        set(&mut row.foreground, meta.foreground);
        if meta.activity {
            row.last_activity_ms = row.last_activity_ms.max(now_ms());
        }
        row.bell_seq = row.bell_seq.max(meta.bell_seq);
        if meta.commands > 0 {
            let seq = row.last_command.map_or(0, |c| c.seq) + meta.commands;
            row.last_command = Some(CommandEnd {
                seq,
                status: meta.status,
            });
        }
        let Some(published) = self.index.terminals.get(&id) else {
            return self.publish_terminal(id);
        };
        let activity_only = TerminalRow {
            last_activity_ms: published.last_activity_ms,
            ..row.clone()
        } == *published;
        // Activity alone waits for a step, even if other changes waited
        // and were undone.
        entry.dirty =
            !activity_only || row.last_activity_ms >= published.last_activity_ms + ACTIVITY_STEP_MS;
        if !entry.dirty {
            return;
        }
        if entry
            .published
            .is_none_or(|at| at.elapsed() >= META_INTERVAL)
        {
            self.publish_terminal(id);
        }
    }

    /// When the next waiting terminal change is due.
    fn next_flush(&self) -> Option<Instant> {
        let publish = self
            .terminals
            .values()
            .filter(|e| e.dirty)
            .filter_map(|e| e.published.map(|at| at + META_INTERVAL));
        let record = self
            .terminals
            .values()
            .filter(|e| e.pending_cwd.is_some())
            .filter_map(|e| e.cwd_written.map(|at| at + META_INTERVAL));
        publish.chain(record).min()
    }

    /// Publishes the terminal changes whose wait is over.
    fn flush_terminals(&mut self) {
        let ids: Vec<TerminalId> = self.terminals.keys().copied().collect();
        for id in ids {
            self.record_cwd(id, false);
        }
        let due: Vec<TerminalId> = self
            .terminals
            .iter()
            .filter(|(_, e)| e.dirty && e.published.is_none_or(|at| at.elapsed() >= META_INTERVAL))
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.publish_terminal(id);
        }
    }

    /// Records the directory terminal `id`'s run reported last and hasn't
    /// recorded, if [`META_INTERVAL`] passed since it last recorded one or
    /// `now`, and puts it in the row, to be published.
    fn record_cwd(&mut self, id: TerminalId, now: bool) {
        let Some(entry) = self.terminals.get_mut(&id) else {
            return;
        };
        let Some(cwd) = entry.pending_cwd.as_deref() else {
            return;
        };
        if !now
            && entry
                .cwd_written
                .is_some_and(|at| at.elapsed() < META_INTERVAL)
        {
            return;
        }
        entry.cwd_written = Some(Instant::now());
        let (terminal, run) = (id.to_string(), entry.row.run.to_string());
        if let Err(e) = crate::terminal::record_cwd(&self.setup.db, &terminal, &run, cwd) {
            // Kept, to be tried again.
            return eprintln!("chasmd: cannot record the directory of terminal {id}: {e}");
        }
        entry.row.cwd = entry.pending_cwd.take();
        entry.dirty = true;
    }

    /// Publishes terminal `id`'s row as folded, if it changed.
    fn publish_terminal(&mut self, id: TerminalId) {
        let Some(entry) = self.terminals.get_mut(&id) else {
            return;
        };
        entry.dirty = false;
        if self.index.terminals.get(&id) == Some(&entry.row) {
            return;
        }
        entry.published = Some(Instant::now());
        let row = entry.row.clone();
        let activity = (self.index.terminals.get(&id)).map(|r| (r.run, r.last_activity_ms));
        if activity != Some((row.run, row.last_activity_ms)) {
            let (terminal, run) = (id.to_string(), row.run.to_string());
            if let Err(e) = crate::terminal::record_activity(
                &self.setup.db,
                &terminal,
                &run,
                row.last_activity_ms,
            ) {
                eprintln!("chasmd: cannot record the activity of terminal {id}: {e}");
            }
        }
        self.index.terminals.insert(id, row.clone());
        self.push(vec![Op::Upsert(Box::new(Row::Terminal(row)))]);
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
                     {} FROM sessions WHERE session_id = ?1",
                    pending_choices_sql()
                ),
                [session.to_string()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        crate::harness::column(r, 2)?,
                        approvals(r, 3)?,
                        chosen(r, 4, 6, 7)?,
                        run_approvals(r, 3, 5)?,
                    ))
                },
            )
            .optional();
        let Ok(Some((cwd, created_ms, harness, approvals, chosen, run_approvals))) = row else {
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
        entry.profile = match session_profile(&self.setup.db, &session.to_string()) {
            Ok(profile) => profile,
            Err(e) => {
                eprintln!("chasmd: cannot read session {session}'s profile: {e}");
                return false;
            }
        };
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
        if let Some(shared) = self.setup.shared.upgrade() {
            let listed: Vec<_> = (worktrees.iter())
                .map(|w| (w.path.clone(), w.branch.clone()))
                .collect();
            crate::merge_removal::listed(&shared, &row.id, listed);
        }
        let mut ops = Vec::new();
        if self.index.projects.get(&row.id) != Some(&row) {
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
        for (key, mut worktree) in fresh {
            let old = self.index.worktrees.get(&key);
            // Nor pull requests: the last stands while the branch does.
            if let Some(old) = old
                && old.branch == worktree.branch
            {
                worktree.pr.clone_from(&old.pr);
            }
            if worktree.diff.is_none()
                && let Some(old) = old
                && old.head == worktree.head
                && old.prunable == worktree.prunable
                && (worktree.main || same_main)
            {
                worktree.diff = old.diff;
            }
            if old != Some(&worktree) {
                self.index.worktrees.insert(key, worktree.clone());
                ops.push(Op::Upsert(Box::new(Row::Worktree(worktree))));
            }
        }
        // Sessions in its worktrees now belong to it, in the same delta.
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        ops.extend(ids.into_iter().filter_map(|id| self.summarize(id)));
        self.push(ops);
    }

    fn diffs(&mut self, project: ProjectId, diffs: Vec<(String, Option<DiffStat>)>) {
        let mut ops = Vec::new();
        for (path, diff) in diffs {
            if let Some(worktree) = self.index.worktrees.get_mut(&(project.clone(), path))
                && worktree.diff != diff
            {
                worktree.diff = diff;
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

    /// The project whose worktree holds `cwd`: the longest worktree path
    /// it is in.
    fn project_of(&self, cwd: &Path) -> Option<ProjectId> {
        self.index
            .worktrees
            .values()
            .filter(|w| cwd.starts_with(&w.path))
            .max_by_key(|w| w.path.len())
            .map(|w| w.project.clone())
    }

    /// Has actors decode, one at a time, the sessions whose index facts
    /// came from a checkpoint short of their current run's end. Each
    /// reports its facts when done.
    fn catch_up(&mut self) {
        let stale = std::mem::take(&mut self.stale);
        if stale.is_empty() {
            return;
        }
        self.seeding.extend(stale.iter().copied());
        let shared = self.setup.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("chasmd-catch-up".into())
            .spawn(move || {
                for session in stale {
                    let Some(shared) = shared.upgrade() else {
                        return;
                    };
                    if let Err(e) = shared.engine().catch_up(&session.to_string()) {
                        eprintln!("chasmd: session {session}: {e}");
                    }
                    shared.publish(GlobalMsg::CaughtUp(session));
                }
            });
        if let Err(e) = spawned {
            eprintln!("chasmd: cannot catch up sessions: {e}");
        }
    }

    /// Republishes the sessions with a cause that lapsed, such as a rate
    /// limit at its reset time.
    fn lapse_attention(&mut self) {
        let now = now_ms();
        if self.next_lapse.is_none_or(|at| now < at) {
            return;
        }
        self.next_lapse = self
            .sessions
            .values()
            .filter_map(|e| e.lapses_ms.filter(|at| now < *at))
            .min();
        let lapsed: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(_, e)| e.lapses_ms.is_some_and(|at| at <= now))
            .map(|(id, _)| *id)
            .collect();
        // Each publishes when it lapses next, if it does.
        for id in lapsed {
            self.publish_session(id);
        }
    }

    fn publish_session(&mut self, id: SessionId) {
        let ops = self.summarize(id).into_iter().collect();
        self.push(ops);
    }

    /// Updates the session's summary row; the op to publish if it changed.
    fn summarize(&mut self, id: SessionId) -> Option<Op> {
        let now = now_ms();
        let project = self.project_of(&self.sessions[&id].real_cwd);
        self.reconcile(id, now);
        self.track(id, now);
        let entry = self.sessions.get_mut(&id).expect("tracked");
        let deadline = entry.snooze().and_then(|s| entry.retry_ms.or(s.until_ms));
        entry.lapses_ms = entry
            .facts
            .next_lapse(now)
            .into_iter()
            .chain(deadline)
            .min();
        if let Some(at) = entry.lapses_ms {
            self.next_lapse = Some(self.next_lapse.map_or(at, |next| next.min(at)));
        }
        // Until it runs and its agent reports its own; read each time
        // the row is built, so it follows edits of the harness's settings.
        let defaults = matches!(entry.facts.status, SessionStatus::New {})
            .then(|| {
                let cwd = Path::new(&entry.cwd);
                let config = crate::profile::current_config();
                let profile = crate::profile::of_session(&self.setup.db, &config, &id.to_string())
                    .inspect_err(|e| eprintln!("chasmd: session {id}: {e}"))
                    .ok()?;
                // Where Claude run there last said it keeps its settings,
                // without profiles; a profile's Claude keeps them in its own.
                let claude_config = (entry.harness == Harness::Claude && !profile.is_configured())
                    .then(|| crate::claude_jsonl::reported_for(&self.setup.db, cwd))
                    .and_then(|found| {
                        found
                            .inspect_err(|e| {
                                eprintln!("chasmd: cannot read Claude's config dirs: {e}")
                            })
                            .ok()
                            .flatten()
                    });
                Some(crate::harness::defaults::of_session(
                    &profile,
                    entry.harness,
                    cwd,
                    entry.chosen.model.as_deref(),
                    claude_config,
                ))
            })
            .flatten();
        let set_aside = entry.disposition.set_aside();
        let summary = SessionSummary {
            id,
            harness: entry.harness,
            approvals: entry.approvals,
            model: entry.chosen.model.clone(),
            mode: entry.chosen.mode,
            effort: entry.chosen.effort.clone(),
            defaults,
            run_approvals: entry.run_approvals,
            cwd: entry.cwd.clone(),
            project,
            profile: entry.profile.clone(),
            title: entry.facts.display_title(),
            status: entry.facts.status.clone(),
            effective_attention: entry
                .facts
                .effective_at(now)
                .filter(|_| !set_aside)
                .cloned(),
            unseen: entry.facts.unseen,
            completed: entry.facts.completed,
            disposition: entry.disposition.disposition(),
            stop: entry.stop.clone(),
            draft_preview: entry.facts.draft_preview.clone(),
            queued: entry.facts.queued,
            background: entry.facts.background.clone(),
            open_request: entry.facts.open_request.clone(),
            created_ms: entry.created_ms,
            last_activity_ms: entry.facts.last_activity_ms.max(entry.created_ms),
        };
        if self.index.sessions.get(&id) == Some(&summary) {
            return None;
        }
        self.index.sessions.insert(id, summary.clone());
        Some(Op::Upsert(Box::new(Row::Session(summary))))
    }

    /// Queues the attention edges of session `id`'s causes in force at
    /// `now`, against those last published: a cleared edge for each that
    /// went, and a raised edge for each that is new and arose after the
    /// startup scan. Before that scan finished, and while the session is
    /// caught up, causes come and go silently.
    fn track(&mut self, id: SessionId, now: i64) {
        let live = self.live(id);
        let entry = self.sessions.get_mut(&id).expect("tracked");
        let in_force: Vec<&EffectiveAttention> = entry.facts.in_force_at(now).collect();
        // A snoozed or settled session shows none: they clear when it is
        // set aside, and are known, so none is raised when it wakes or is
        // restored.
        let next = if entry.disposition.set_aside() {
            Vec::new()
        } else {
            in_force.clone()
        };
        if let Some(since) = live {
            for cause_id in &entry.active {
                if !next.iter().any(|a| &a.cause_id == cause_id) {
                    self.edges.push(ServerMsg::AttentionCleared {
                        cause_id: cause_id.clone(),
                        session: id,
                        at_ms: now,
                    });
                }
            }
            for a in &next {
                if a.cause_ms > since && !entry.known.contains(&a.cause_id) {
                    self.edges.push(ServerMsg::AttentionRaised {
                        cause_id: a.cause_id.clone(),
                        session: id,
                        at_ms: a.cause_ms,
                        reason: Some(a.reason.clone()),
                    });
                }
            }
        }
        entry.active = next.iter().map(|a| a.cause_id.clone()).collect();
        entry
            .known
            .extend(in_force.iter().map(|a| a.cause_id.clone()));
    }

    /// When the startup scan finished, if it has and session `id` isn't
    /// being caught up: its facts are then whole, and its causes since
    /// then are raised.
    fn live(&mut self, id: SessionId) -> Option<i64> {
        self.live_since().filter(|_| !self.seeding.contains(&id))
    }

    fn live_since(&mut self) -> Option<i64> {
        if self.live_since.is_none() {
            self.live_since = self.setup.shared.upgrade().and_then(|s| s.recovered_at());
        }
        self.live_since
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
            entry.retry_ms = None;
            entry.fresh |= entry.snooze().is_some();
        }
        self.publish_session(id);
    }

    /// Ends session `id`'s snooze at its deadline, or, once its facts are
    /// whole, on an urgent cause in force that wasn't open when it began.
    /// A checkpoint short of its run's end may be stale, so what it shows
    /// wakes nothing until the session actor reports.
    fn reconcile(&mut self, id: SessionId, now: i64) {
        let live = self.live(id).is_some();
        let entry = self.sessions.get_mut(&id).expect("tracked");
        let Some(snooze) = entry.snooze() else {
            if live {
                entry.fresh = false;
            }
            return;
        };
        if entry.retry_ms.is_some_and(|at| now < at) {
            return;
        }
        let due = snooze.until_ms.is_some_and(|at| at <= now);
        let needed = live
            && entry.fresh
            && entry.facts.in_force_at(now).any(|a| {
                a.rank == AttentionRank::NeedsYou && !snooze.baseline.contains(&a.cause_id)
            });
        if live {
            entry.fresh = false;
        }
        if !(due || needed) {
            return;
        }
        let session = id.to_string();
        let woke = disposition::wake_at(&self.setup.db, &session, entry.disposition.generation)
            .and_then(|woke| match woke {
                Some(generation) => Ok(disposition::Stored {
                    generation,
                    ..disposition::Stored::default()
                }),
                // An action changed it first; its Ack reads it again.
                None => disposition::read(&self.setup.db, &session),
            });
        match woke {
            Ok(d) => {
                entry.disposition = d;
                entry.retry_ms = None;
            }
            Err(e) => {
                // Still snoozed, as stored: tried again in a moment.
                eprintln!("chasmd: cannot wake session {id}: {e}");
                entry.retry_ms = Some(now + WAKE_RETRY_MS);
                entry.fresh |= needed;
            }
        }
    }

    fn update_phase(&mut self) {
        if !self.rechecked && self.live_since().is_some() {
            self.rechecked = true;
            // Recovery's facts are whole: they may wake snoozes.
            let woken: Vec<SessionId> = self
                .sessions
                .iter()
                .filter(|(_, e)| e.fresh && e.snooze().is_some())
                .map(|(id, _)| *id)
                .collect();
            for id in woken {
                self.publish_session(id);
            }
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
        self.index.known = crate::ownership::known(&crate::profile::current_config());
        match projects(&self.setup.db) {
            Ok(rows) => {
                for row in rows {
                    if let Some(known) = self.index.projects.get_mut(&row.id) {
                        *known = row;
                    }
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
                Ok(_) => {}
                Err(e) => eprintln!("chasmd: cannot read session {id}'s profile: {e}"),
            }
        }
        let snapshot = self.index.snapshot();
        self.subs
            .retain(|(conn, sub)| conn.push_snapshot(*sub, snapshot.clone()));
    }

    fn push_daemon(&mut self) {
        let row = self
            .index
            .daemon()
            .map(|d| Op::Upsert(Box::new(Row::Daemon(d))));
        self.push(row.into_iter().collect());
    }

    /// Takes each harness's newest plan usage report among its sessions'
    /// facts, by when it was observed, and publishes the daemon row if
    /// that changed.
    fn update_usage(&mut self) {
        let mut newest: BTreeMap<Harness, &chasm_model::PlanUsage> = BTreeMap::new();
        for entry in self.sessions.values() {
            if let Some(usage) = &entry.facts.plan_usage {
                let slot = newest.entry(entry.harness).or_insert(usage);
                if usage.at_ms > slot.at_ms {
                    *slot = usage;
                }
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
    fn push(&mut self, ops: Vec<Op>) {
        if !ops.is_empty() {
            let index = &self.index;
            let ops: Vec<Op> = ops.into_iter().map(|op| index.op(op)).collect();
            self.subs.retain(|(conn, sub)| {
                conn.push_ops(*sub, ops.clone(), || index.snapshot())
                    .is_some()
            });
        }
        for edge in std::mem::take(&mut self.edges) {
            self.broadcast(edge);
        }
    }

    fn broadcast(&mut self, msg: ServerMsg) {
        self.welcomed
            .retain(|_, conn| conn.push_global(msg.clone()));
    }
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
) -> (LiveState, bool) {
    let session = &id.to_string();
    let Ok(driver) = crate::harness::driver(harness) else {
        return (LiveState::default(), true);
    };
    let restored = match cache::checkpoint(cache, session) {
        Ok(Some(c)) => Projector::restore(driver, &c.state).ok(),
        Ok(None) => Some(Projector::new(driver)),
        Err(_) => None,
    };
    let readable = restored.is_some();
    let mut projector = restored.unwrap_or_else(|| Projector::new(driver));
    let (Some(seq), Ok(Some(end))) = (parse_run(run), seal::ended(db, session, run)) else {
        return (projector.live().clone(), !readable);
    };
    let cursor = projector.cursor();
    if cursor.run > Some(seq) || (cursor.run == Some(seq) && cursor.ended) {
        return (projector.live().clone(), false);
    }
    let ended_ms = seal::ended_ms(db, session, run).ok().flatten().unwrap_or(0);
    if cursor.run < Some(seq) {
        projector.begin_run(seq);
    }
    let by_chasm = seal::stopped_by_chasm(db, session, run).ok().flatten();
    let outcome = crate::session::outcome(end, by_chasm);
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
    (live, true)
}

impl TerminalEntry {
    fn new(row: TerminalRow) -> Self {
        Self {
            row,
            dirty: false,
            published: None,
            pending_cwd: None,
            cwd_written: None,
        }
    }
}

/// The lifecycle a run state shows; `None` for a state that says nothing
/// about the shell.
fn lifecycle(state: &RunState, detail: &str) -> Option<TerminalLifecycle> {
    let failed = |fallback: &str| TerminalLifecycle::Failed {
        message: if detail.is_empty() {
            fallback.to_owned()
        } else {
            detail.to_owned()
        },
    };
    Some(match state {
        RunState::Starting => TerminalLifecycle::Starting {},
        RunState::Attached { .. } => TerminalLifecycle::Running {},
        RunState::Exited { status, signal } => TerminalLifecycle::Exited {
            status: *status,
            signal: *signal,
        },
        RunState::SpawnFailed => failed("the shell never started"),
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => failed("the terminal's PTY shim died"),
        RunState::Interrupted {
            reason: InterruptReason::HostRestart,
        } => failed("the host restarted"),
        RunState::Blocked => TerminalLifecycle::Blocked {
            message: if detail.is_empty() {
                "chasmd can't reach the shell".to_owned()
            } else {
                detail.to_owned()
            },
        },
        RunState::Missing => return None,
    })
}

const TERMINAL_COLUMNS: &str = "t.terminal_id, t.project_id, t.worktree, \
     CASE WHEN t.one_shot THEN 'command-popup' ELSE t.kind END, t.current_run, \
     t.created_at, r.reported_cwd, r.command, r.command_name, r.last_activity_at FROM terminals t \
     LEFT JOIN terminal_runs r \
     ON r.terminal_id = t.terminal_id AND r.run_id = t.current_run WHERE t.closed_at IS NULL";

/// Every open terminal's row as its registry and its current run's
/// recorded end show it.
fn open_terminals(db: &Connection) -> rusqlite::Result<Vec<TerminalRow>> {
    let mut stmt = db.prepare(&format!("SELECT {TERMINAL_COLUMNS} ORDER BY t.created_at"))?;
    let rows = stmt
        .query_map([], read_terminal)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .flatten()
        .map(|row| with_end(db, row))
        .collect()
}

fn open_terminal_ids(db: &Connection) -> rusqlite::Result<std::collections::HashSet<TerminalId>> {
    let mut stmt =
        db.prepare_cached("SELECT terminal_id FROM terminals WHERE closed_at IS NULL")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids.iter().filter_map(|id| id.parse().ok()).collect())
}

/// Open terminal `id`'s row, as [`open_terminals`] reads it.
fn terminal_row(db: &Connection, id: &str) -> rusqlite::Result<Option<TerminalRow>> {
    db.query_row(
        &format!("SELECT {TERMINAL_COLUMNS} AND t.terminal_id = ?1"),
        [id],
        read_terminal,
    )
    .optional()
    .map(Option::flatten)?
    .map(|row| with_end(db, row))
    .transpose()
}

/// A `terminals` row's terminal row, starting, with the directory its
/// current run last reported and the command it runs; `None` for a row
/// chasmd didn't write.
fn read_terminal(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<TerminalRow>> {
    let id: String = r.get(0)?;
    let kind: String = r.get(3)?;
    let run: String = r.get(4)?;
    let created_ms: i64 = r.get(5)?;
    let (Ok(id), Some(run)) = (id.parse::<TerminalId>(), parse_run(&run)) else {
        return Ok(None);
    };
    Ok(Some(TerminalRow {
        id,
        worktree: WorktreeRef {
            project: ProjectId(r.get(1)?),
            path: r.get(2)?,
        },
        kind: match kind.as_str() {
            "popup" => TerminalKind::Popup,
            "command-popup" => TerminalKind::CommandPopup,
            _ => TerminalKind::Shell,
        },
        run,
        lifecycle: TerminalLifecycle::Starting {},
        title: None,
        cwd: r.get(6)?,
        foreground: None,
        created_ms,
        last_activity_ms: r
            .get::<_, Option<i64>>(9)?
            .map_or(created_ms, |at| at.max(created_ms)),
        bell_seq: 0,
        last_command: None,
        command: r
            .get::<_, Option<String>>(7)?
            .map(|command| -> rusqlite::Result<_> {
                Ok(TerminalCommand {
                    command,
                    name: r.get(8)?,
                })
            })
            .transpose()?,
    }))
}

/// `row` with its current run's recorded end, if it has one.
fn with_end(db: &Connection, mut row: TerminalRow) -> rusqlite::Result<TerminalRow> {
    let (id, run) = (row.id.to_string(), row.run.to_string());
    if let Some(end) = seal::ended(db, &id, &run)? {
        let detail = seal::detail(db, &id, &run)?.unwrap_or_default();
        row.lifecycle = lifecycle(&end.into(), &detail).unwrap_or(row.lifecycle);
        let ended_ms: i64 = db.query_row(
            "SELECT ended_at FROM runs WHERE session_id = ?1 AND run_id = ?2",
            [&id, &run],
            |r| r.get(0),
        )?;
        row.last_activity_ms = row.last_activity_ms.max(ended_ms);
    }
    Ok(row)
}

/// Every registered project.
pub fn projects(db: &Connection) -> rusqlite::Result<Vec<ProjectRow>> {
    let mut stmt = db.prepare(
        "SELECT project_id, name, root, common_git_dir, last_harness, profile_id FROM projects \
         ORDER BY created_at",
    )?;
    stmt.query_map([], |r| {
        Ok(ProjectRow {
            id: ProjectId(r.get(0)?),
            name: r.get(1)?,
            root: r.get(2)?,
            common_git_dir: r.get(3)?,
            last_harness: last_harness(r, 4)?,
            profile: r.get(5)?,
        })
    })?
    .collect()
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
fn profiles() -> Vec<ProfileRow> {
    let config = crate::profile::current_config();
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
            harnesses: harness_rows(crate::profile::Profile::resolve(&config, &p.id)),
        })
        .collect()
}

/// Whether chasmd can start each harness's agents in the default profile.
fn harnesses() -> Vec<HarnessRow> {
    harness_rows(crate::profile::Profile::default_of(
        &crate::profile::current_config(),
    ))
}

/// Whether chasmd can start each harness's agents in `profile`.
fn harness_rows(profile: Result<crate::profile::Profile, String>) -> Vec<HarnessRow> {
    Harness::ALL
        .into_iter()
        .map(|harness| HarnessRow {
            harness,
            availability: match &profile {
                Ok(profile) => crate::harness::availability(harness, profile),
                Err(_) => chasm_protocol::Availability::Missing {},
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inbox_folds_a_runs_metadata_behind_one_message() {
        let inbox = MetaInbox::default();
        assert!(inbox.push("t", "1", Meta::Title("a".into())));
        assert!(!inbox.push("t", "1", Meta::Title("b".into())));
        assert!(!inbox.push("t", "1", Meta::Bell { seq: 3 }));
        assert!(!inbox.push("t", "1", Meta::Bell { seq: 2 }));
        assert!(!inbox.push("t", "1", Meta::CommandFinished { status: Some(1) }));
        assert!(!inbox.push("t", "1", Meta::CommandFinished { status: None }));
        assert!(inbox.push("t", "2", Meta::Activity { out_offset: 9 }));
        let one = inbox.take("t", "1").unwrap();
        assert_eq!(one.title.as_deref(), Some("b"));
        assert_eq!((one.bell_seq, one.commands, one.status), (3, 2, None));
        assert!(!one.activity);
        assert!(inbox.take("t", "1").is_none());
        assert!(inbox.take("t", "2").unwrap().activity);
        // Taken, the run's next metadata needs a message again.
        assert!(inbox.push("t", "1", Meta::Bell { seq: 4 }));
    }
}
