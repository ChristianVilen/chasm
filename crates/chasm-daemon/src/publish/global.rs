//! The global actor: owns the `Index` and `Workspace` topics, welcomes
//! connections and broadcasts connection-wide messages.
//!
//! Index rows are whole records, published only when they differ from what
//! was published last. Session rows combine the `sessions` table with the
//! [`SessionFacts`] each session actor reports when they change, which they
//! don't while text streams; sessions without a running actor start from
//! their cache checkpoint. Project rows come from the `projects` table and
//! their worktrees from git, read on the catalog thread, never here.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::time::Duration;

use chasm_model::{InstanceId, LiveState, SessionId};
use chasm_protocol::{
    AttentionLevel, DaemonPhase, DaemonRow, Key, Op, ProjectId, ProjectRow, Row, ServerMsg,
    SessionStatus, SessionSummary, SubId, Topic, TopicSnapshot, WorktreeRow,
};
use rusqlite::{Connection, OptionalExtension};

use super::SessionFacts;
use super::out::{Conn, ConnId};
use crate::Shared;
use crate::cache;
use crate::projector::Projector;

/// How often the daemon phase is looked at between nudges.
const PHASE_POLL: Duration = Duration::from_millis(250);

pub enum GlobalMsg {
    /// Queues `Welcome` with the current phase and starts broadcasting to
    /// `conn`; answers on `done` once queued.
    Welcome {
        conn: Arc<Conn>,
        protocol: u16,
        done: Sender<()>,
    },
    Closed(ConnId),
    /// A session was created.
    Session(SessionId),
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
    /// Reload every project's worktrees.
    Refresh,
    /// The daemon phase may have changed.
    Phase,
    /// Answers once every message sent before it is handled.
    Fence(Sender<()>),
    /// The stored UI state changed: `Workspace` subscriptions get a
    /// further snapshot.
    UiState,
    /// Queues an action's `Ack` behind every row update sent before it.
    Ack(Ack),
}

/// An action's `Ack`, for the actors that publish what the action changed
/// to queue on `conn` after it. `done` is told once it is queued.
pub struct Ack {
    pub conn: Arc<Conn>,
    pub msg: ServerMsg,
    pub done: Sender<()>,
}

/// What the actor needs from the rest of chasmd.
pub struct Setup {
    pub shared: Weak<Shared>,
    pub db: Connection,
    pub cache_path: PathBuf,
    pub instance: InstanceId,
    pub projection_epoch: u64,
    pub catalog: Sender<super::catalog::Load>,
}

struct SessionEntry {
    cwd: String,
    /// `cwd` with symlinks resolved, as git reports worktree paths.
    real_cwd: PathBuf,
    created_ms: i64,
    facts: SessionFacts,
}

impl SessionEntry {
    fn new(cwd: String, created_ms: i64, facts: SessionFacts) -> Self {
        let real_cwd = std::fs::canonicalize(&cwd).unwrap_or_else(|_| PathBuf::from(&cwd));
        Self {
            cwd,
            real_cwd,
            created_ms,
            facts,
        }
    }
}

/// The Index topic's rows.
#[derive(Default)]
struct Index {
    phase: Option<DaemonPhase>,
    sessions: BTreeMap<SessionId, SessionSummary>,
    projects: BTreeMap<ProjectId, ProjectRow>,
    worktrees: BTreeMap<(ProjectId, String), WorktreeRow>,
}

impl Index {
    fn snapshot(&self) -> TopicSnapshot {
        let mut rows = Vec::new();
        if let Some(phase) = &self.phase {
            rows.push(Row::Daemon(DaemonRow {
                phase: phase.clone(),
            }));
        }
        rows.extend(self.projects.values().cloned().map(Row::Project));
        rows.extend(self.worktrees.values().cloned().map(Row::Worktree));
        rows.extend(self.sessions.values().cloned().map(Row::Session));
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
    index: Index,
}

pub fn run(setup: Setup, rx: Receiver<GlobalMsg>) {
    let mut actor = Actor {
        setup,
        welcomed: HashMap::new(),
        subs: Vec::new(),
        workspace: Vec::new(),
        sessions: BTreeMap::new(),
        cataloged: HashSet::new(),
        index: Index::default(),
    };
    actor.index.phase = Some(actor.phase());
    actor.load();
    loop {
        match rx.recv_timeout(PHASE_POLL) {
            Ok(msg) => actor.handle(msg),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if actor.setup.shared.strong_count() == 0 {
            return;
        }
        actor.update_phase();
    }
}

impl Actor {
    fn workspace_snapshot(&self) -> TopicSnapshot {
        let ui_state = ui_state(&self.setup.db)
            .inspect_err(|e| eprintln!("chasmd: cannot read ui_state: {e}"))
            .ok()
            .flatten();
        TopicSnapshot::Workspace { ui_state }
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
        if let Err(e) = self.load_sessions() {
            eprintln!("chasmd: cannot list sessions for the index: {e}");
        }
        match projects(&self.setup.db) {
            Ok(rows) => {
                for row in rows {
                    let root = row.root.clone();
                    self.index.projects.insert(row.id.clone(), row);
                    self.catalog(&root);
                }
            }
            Err(e) => eprintln!("chasmd: cannot list projects: {e}"),
        }
        let cwds: Vec<String> = self.sessions.values().map(|s| s.cwd.clone()).collect();
        for cwd in cwds {
            self.catalog(&cwd);
        }
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        for id in ids {
            self.summarize(id);
        }
    }

    fn load_sessions(&mut self) -> rusqlite::Result<()> {
        let cache = cache::open_reader(&self.setup.cache_path)?;
        let mut stmt = self.setup.db.prepare(
            "SELECT session_id, cwd, current_run, created_at FROM sessions ORDER BY session_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (id, cwd, run, created_ms) = row?;
            let Ok(session) = id.parse::<SessionId>() else {
                continue;
            };
            let (live, facts) = match run {
                Some(run) => cold_facts(&self.setup.db, &cache, session, &run, created_ms),
                None => (
                    LiveState::default(),
                    SessionFacts::from_live(&session, &LiveState::default(), created_ms),
                ),
            };
            let facts = match crate::command::control(&self.setup.db, &id) {
                Ok(control) => facts.with_control(&live, &control),
                Err(e) => {
                    eprintln!("chasmd: session {id}: {e}");
                    facts
                }
            };
            self.sessions
                .insert(session, SessionEntry::new(cwd, created_ms, facts));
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
                    if conn.subscribe(sub, self.workspace_snapshot()) {
                        self.workspace.push((conn, sub));
                    }
                }
                _ => unreachable!("session topics go to their session"),
            },
            GlobalMsg::UiState => {
                let snapshot = self.workspace_snapshot();
                for (conn, sub) in &self.workspace {
                    conn.push_snapshot(*sub, snapshot.clone());
                }
            }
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
                if !self.sessions.contains_key(&session) {
                    // A session can be created with a queued prompt.
                    let live = LiveState::default();
                    let mut facts = SessionFacts::from_live(&session, &live, 0);
                    match crate::command::control(&self.setup.db, &session.to_string()) {
                        Ok(control) => facts = facts.with_control(&live, &control),
                        Err(e) => eprintln!("chasmd: session {session}: {e}"),
                    }
                    if self.adopt(session, facts) {
                        self.publish_session(session);
                    }
                }
            }
            GlobalMsg::Facts { session, mut facts } => {
                let raised = match self.sessions.get_mut(&session) {
                    Some(entry) => {
                        // A session actor loaded without new output reports
                        // no time; activity never goes back.
                        facts.last_activity_ms =
                            facts.last_activity_ms.max(entry.facts.last_activity_ms);
                        if entry.facts == facts {
                            return;
                        }
                        let raised = facts
                            .attention
                            .clone()
                            .filter(|a| entry.facts.attention.as_ref() != Some(a));
                        entry.facts = facts;
                        raised
                    }
                    None => {
                        let raised = facts.attention.clone();
                        if !self.adopt(session, facts) {
                            return;
                        }
                        raised
                    }
                };
                self.publish_session(session);
                if let Some(attention) = raised {
                    let at_ms = self.index.sessions[&session].last_activity_ms;
                    self.broadcast(ServerMsg::AttentionRaised {
                        cause_id: attention.cause_id,
                        session,
                        level: attention.level,
                        at_ms,
                    });
                }
            }
            GlobalMsg::Project { row, worktrees } => self.project(row, worktrees),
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
            GlobalMsg::Phase => {}
            GlobalMsg::Fence(done) => {
                let _ = done.send(());
            }
            GlobalMsg::Ack(ack) => {
                ack.conn.push_global(ack.msg);
                let _ = ack.done.send(());
            }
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
                "SELECT cwd, created_at FROM sessions WHERE session_id = ?1",
                [session.to_string()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional();
        let Ok(Some((cwd, created_ms))) = row else {
            return false;
        };
        self.catalog(&cwd);
        self.sessions
            .insert(session, SessionEntry::new(cwd, created_ms, facts));
        true
    }

    fn catalog(&mut self, path: &str) {
        if self.cataloged.insert(path.to_owned()) {
            let _ = self.setup.catalog.send(super::catalog::Load::path(path));
        }
    }

    fn project(&mut self, row: ProjectRow, worktrees: Vec<WorktreeRow>) {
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
        for (key, worktree) in fresh {
            if self.index.worktrees.get(&key) != Some(&worktree) {
                self.index.worktrees.insert(key, worktree.clone());
                ops.push(Op::Upsert(Box::new(Row::Worktree(worktree))));
            }
        }
        // Sessions in its worktrees now belong to it, in the same delta.
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        ops.extend(ids.into_iter().filter_map(|id| self.summarize(id)));
        self.push(ops);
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

    fn publish_session(&mut self, id: SessionId) {
        if let Some(op) = self.summarize(id) {
            self.push(vec![op]);
        }
    }

    /// Updates the session's summary row; the op to publish if it changed.
    fn summarize(&mut self, id: SessionId) -> Option<Op> {
        let entry = &self.sessions[&id];
        let summary = SessionSummary {
            id,
            cwd: entry.cwd.clone(),
            project: self.project_of(&entry.real_cwd),
            title: None,
            status: entry.facts.status.clone(),
            attention: entry.facts.attention.clone(),
            unseen: entry.facts.unseen,
            draft_preview: entry.facts.draft_preview.clone(),
            queued: entry.facts.queued,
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

    fn update_phase(&mut self) {
        let phase = self.phase();
        if self.index.phase.as_ref() == Some(&phase) {
            return;
        }
        let ready = matches!(phase, DaemonPhase::Ready {});
        self.index.phase = Some(phase.clone());
        self.push(vec![Op::Upsert(Box::new(Row::Daemon(DaemonRow { phase })))]);
        if ready {
            self.broadcast(ServerMsg::DaemonReady {});
        }
    }

    fn push(&mut self, ops: Vec<Op>) {
        if ops.is_empty() {
            return;
        }
        let index = &self.index;
        self.subs.retain(|(conn, sub)| {
            conn.push_ops(*sub, ops.clone(), || index.snapshot())
                .is_some()
        });
    }

    fn broadcast(&mut self, msg: ServerMsg) {
        self.welcomed
            .retain(|_, conn| conn.push_global(msg.clone()));
    }
}

/// A session's live state as of its last checkpoint, and its facts with
/// its current run's recorded end, for a session no actor has reported on.
fn cold_facts(
    db: &Connection,
    cache: &Connection,
    id: SessionId,
    run: &str,
    created_ms: i64,
) -> (LiveState, SessionFacts) {
    let session = &id.to_string();
    let live = cache::checkpoint(cache, session)
        .ok()
        .flatten()
        .and_then(|c| Projector::restore(&c.state).ok())
        .map(|p| p.live().clone())
        .unwrap_or_default();
    let mut facts = SessionFacts::from_live(&id, &live, created_ms);
    let ended = db
        .query_row(
            "SELECT end_reason, ended_at FROM runs WHERE session_id = ?1 AND run_id = ?2",
            [session, run],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    let Some((reason, ended_ms)) = ended else {
        return (live, facts);
    };
    facts.last_activity_ms = facts.last_activity_ms.max(ended_ms);
    // A recorded end outranks a checkpoint taken before it.
    if !matches!(
        facts.status,
        SessionStatus::Ended {} | SessionStatus::Failed { .. }
    ) {
        facts.status = if reason == "spawn_failed" {
            SessionStatus::Failed {
                message: "the agent never started".to_owned(),
            }
        } else {
            SessionStatus::Ended {}
        };
        facts.open_request = None;
        if facts
            .attention
            .as_ref()
            .is_some_and(|a| a.level == AttentionLevel::NeedsInput)
        {
            facts.attention = None;
        }
    }
    (live, facts)
}

/// Every registered project.
pub fn projects(db: &Connection) -> rusqlite::Result<Vec<ProjectRow>> {
    let mut stmt = db.prepare(
        "SELECT project_id, name, root, common_git_dir FROM projects ORDER BY created_at",
    )?;
    stmt.query_map([], |r| {
        Ok(ProjectRow {
            id: ProjectId(r.get(0)?),
            name: r.get(1)?,
            root: r.get(2)?,
            common_git_dir: r.get(3)?,
        })
    })?
    .collect()
}

fn ui_state(db: &Connection) -> rusqlite::Result<Option<String>> {
    db.query_row("SELECT blob FROM ui_state WHERE id = 1", [], |r| r.get(0))
        .optional()
}
