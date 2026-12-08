//! What removing a worktree does beside git: the fence against new starts
//! in it, its agents and terminals as the remove dialog shows them, and
//! settling and closing them before the removal checks the worktree.
//!
//! A rewind or an undo putting a worktree's files back holds the same
//! fence while its `rewind_files` row is there ([`fenced`]).
//!
//! A removal's `worktree_ops` row names the worktree's canonical path.
//! While the row is running, actions that would start or wake something
//! there ([`starts_in`]) are rejected as `WorktreeBusy`: a new agent or
//! terminal, a prompt or an answer to an agent of it, a restore. The check
//! runs in the action's own transaction, so an action either commits
//! before the row (and its agent or terminal is one the removal finds) or
//! is refused.
//!
//! An inspection's processes are split by run identity
//! ([`chasm_run::procs::run_members`]): those of the current runs of the
//! worktree's agents and terminals are theirs, shown with them and
//! stopped with them; the rest are left running and listed apart. The
//! token a client passes back is [`RemoveToken`]: the git token with only
//! those other processes, and the agents and terminals shown. So a
//! process of chasm's left after they are stopped is new to the check
//! that follows, and stops the removal.
//!
//! Before stopping anything, the removal compares the worktree's agents
//! and terminals with the token: one that appeared, or an agent that got
//! busy, asks again. Files aren't compared then: an agent mid-turn writes
//! them until it is stopped, and the check after it compares them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chasm_model::{SessionId, TerminalId, TurnState};
use chasm_protocol::{
    Action, UnpushedCommit, WorktreeAgent, WorktreeAgentState, WorktreeInspection, WorktreeProcess,
    WorktreeTerminal, WorktreeUpstream,
};
use chasm_run::session_dir::{self, CHILD, ChildInfo};
use chasm_run::{procs, run_dir};
use chasm_worktree::inspect::{Inspection, Upstream};
use chasm_worktree::{FailKind, StepError, Token};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::publish::global::GlobalMsg;
use crate::{Shared, disposition, layout, now_ms, seal, stop, terminal};

/// How long the worktree's agents and terminals get to end.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(60);
const DRAIN_POLL: Duration = Duration::from_millis(100);

/// Whether a running removal, or a rewind or undo putting files back
/// ([`crate::rewind`]), holds `dir` or a directory above it.
pub(crate) fn fenced(tx: &Connection, dir: &Path) -> rusqlite::Result<bool> {
    let mut stmt = tx.prepare_cached(
        "SELECT path FROM worktree_ops WHERE kind = 'remove' AND state = 'running' \
         AND path IS NOT NULL UNION ALL SELECT top FROM rewind_files",
    )?;
    let paths = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(paths.iter().any(|p| dir.starts_with(p)))
}

/// Whether a running removal holds the directory of `session`.
pub(crate) fn holds_session(tx: &Connection, session: &str) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    let cwd: Option<String> = tx
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    match cwd {
        Some(cwd) => fenced(tx, Path::new(&cwd)),
        None => Ok(false),
    }
}

/// The directories `action` would start or wake an agent or terminal in,
/// if it would: `allocated` is a new or forked session's canonical
/// directory, `target` the worktree a terminal or layout action names,
/// `fresh` whether a layout action makes a new resource there, `reopen`
/// where a reopened terminal starts, which may be in another worktree.
pub(crate) fn starts_in(
    tx: &Connection,
    action: &Action,
    allocated: Option<&str>,
    target: Option<&str>,
    fresh: bool,
    reopen: Option<&str>,
) -> rusqlite::Result<Vec<PathBuf>> {
    let session_dir = |session: &SessionId| -> rusqlite::Result<Option<PathBuf>> {
        use rusqlite::OptionalExtension;
        tx.query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map(|cwd| cwd.map(PathBuf::from))
    };
    Ok(match action {
        Action::NewSession { .. } | Action::ForkSession { .. } | Action::HandOver { .. } => {
            allocated.map(PathBuf::from).into_iter().collect()
        }
        Action::Send { session, .. }
        | Action::Resend { session, .. }
        | Action::SendQueuedNow { session, .. }
        | Action::Restore { session }
        | Action::UndoSettle { session, .. }
        | Action::Approve { session, .. }
        | Action::ApproveAlways { session, .. }
        | Action::Deny { session, .. }
        | Action::Answer { session, .. } => session_dir(session)?.into_iter().collect(),
        Action::CreateShell { .. } | Action::EnsurePopup { .. } | Action::RunPopup { .. } => {
            target.map(PathBuf::from).into_iter().collect()
        }
        Action::Layout(_) if fresh => target.map(PathBuf::from).into_iter().collect(),
        Action::ReopenTerminal { terminal, .. } => {
            use rusqlite::OptionalExtension;
            let worktree = tx
                .query_row(
                    "SELECT worktree FROM terminals WHERE terminal_id = ?1",
                    [terminal.to_string()],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .map(PathBuf::from);
            // As the run's start resolves it: a shell reports the path it
            // was given, which may be a link into another worktree.
            let reopen =
                reopen.map(|cwd| std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.into()));
            worktree.into_iter().chain(reopen).collect()
        }
        _ => Vec::new(),
    })
}

/// What a client passes back to remove a worktree: what it was shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RemoveToken {
    /// With only the processes that aren't the worktree's agents' or
    /// terminals'.
    pub git: Token,
    /// The agents shown, whether each was busy, and its running tasks.
    pub agents: Vec<(SessionId, bool, Vec<String>)>,
    /// The terminals shown, and the commands running in each, by pid and
    /// start time.
    pub terminals: Vec<(TerminalId, Vec<(i32, u64)>)>,
}

impl RemoveToken {
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("a token serializes")
    }

    pub fn decode(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("not an inspection token: {e}"))
    }
}

/// An agent of the worktree.
struct Agent {
    session: SessionId,
    settled: bool,
    /// Its current run, if it hasn't ended.
    run: Option<String>,
    /// Its current run, ended or not.
    last_run: Option<String>,
}

/// A terminal of the worktree.
struct Term {
    terminal: TerminalId,
    open: bool,
    run: String,
    ended: bool,
}

/// The worktree's agents and terminals, settled and closed ones included.
struct Inventory {
    agents: Vec<Agent>,
    terminals: Vec<Term>,
}

fn inventory(db: &Connection, path: &Path) -> rusqlite::Result<Inventory> {
    let mut agents = Vec::new();
    let rows: Vec<(String, String, Option<String>)> = db
        .prepare("SELECT session_id, cwd, current_run FROM sessions ORDER BY created_at")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, cwd, run) in rows {
        if !Path::new(&cwd).starts_with(path) {
            continue;
        }
        let Ok(session) = id.parse() else { continue };
        let live_run = match &run {
            Some(run) if seal::ended(db, &id, run)?.is_none() => Some(run.clone()),
            _ => None,
        };
        agents.push(Agent {
            session,
            settled: disposition::is_settled(db, &id)?,
            run: live_run,
            last_run: run,
        });
    }
    let mut terminals = Vec::new();
    let rows: Vec<(String, String, String, Option<i64>)> = db
        .prepare(
            "SELECT terminal_id, worktree, current_run, closed_at FROM terminals \
             ORDER BY created_at",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, worktree, run, closed) in rows {
        if !Path::new(&worktree).starts_with(path) {
            continue;
        }
        let Ok(terminal) = id.parse() else { continue };
        let ended = seal::ended(db, &id, &run)?.is_some();
        if closed.is_some() && ended {
            continue;
        }
        terminals.push(Term {
            terminal,
            open: closed.is_none(),
            run,
            ended,
        });
    }
    Ok(Inventory { agents, terminals })
}

/// Who a run's processes belong to.
#[derive(Clone, Copy)]
enum Owner {
    Agent,
    /// A terminal; `true` for its shell itself.
    Terminal(TerminalId, bool),
}

/// The processes of the inventory's runs, by pid. An agent's ended run
/// counts: what is left of it is its.
fn owners(shared: &Shared, inv: &Inventory) -> HashMap<i32, Owner> {
    let mut owners = HashMap::new();
    let mut add = |id: String, run: &str, owner: &dyn Fn(bool) -> Owner| {
        let child: Option<ChildInfo> =
            session_dir::read_json(&run_dir(&shared.paths, &id, run), CHILD)
                .ok()
                .flatten();
        let Some(child) = child else { return };
        for pid in procs::run_members(&child).unwrap_or_default() {
            owners.insert(pid, owner(pid == child.pid));
        }
    };
    for agent in &inv.agents {
        if let Some(run) = &agent.last_run {
            add(agent.session.to_string(), run, &|_| Owner::Agent);
        }
    }
    for term in &inv.terminals {
        let terminal = term.terminal;
        add(terminal.to_string(), &term.run, &|shell| {
            Owner::Terminal(terminal, shell)
        });
    }
    owners
}

/// `found` as the remove dialog shows it, with its agents and terminals
/// and the token to remove it by.
pub(crate) fn inspection(shared: &Shared, found: Inspection) -> Result<WorktreeInspection, String> {
    let inv = shared
        .with_db(|db| inventory(db, &found.path))
        .map_err(|e| e.to_string())?;
    let owners = owners(shared, &inv);
    let mut agents = Vec::new();
    for agent in inv.agents.iter().filter(|a| !a.settled) {
        let live = shared
            .engine()
            .live(&agent.session.to_string())
            .map_err(|e| format!("cannot read agent {}: {e}", agent.session))?;
        let state = if !live.open_requests.is_empty() {
            WorktreeAgentState::Waiting {}
        } else if matches!(live.turn, TurnState::Running { .. }) {
            WorktreeAgentState::Working {}
        } else {
            WorktreeAgentState::Idle {}
        };
        let tasks = live
            .tasks
            .iter()
            .filter(|t| t.status == chasm_model::TaskStatus::Running)
            .map(|t| t.description.clone())
            .collect();
        agents.push(WorktreeAgent {
            session: agent.session,
            state,
            tasks,
        });
    }
    let mut terminals: Vec<WorktreeTerminal> = inv
        .terminals
        .iter()
        .filter(|t| t.open)
        .map(|t| WorktreeTerminal {
            terminal: t.terminal,
            running: Vec::new(),
        })
        .collect();
    let mut others = Vec::new();
    let mut commands: HashMap<TerminalId, Vec<(i32, u64)>> = HashMap::new();
    for process in &found.processes {
        match owners.get(&process.pid) {
            Some(Owner::Agent) | Some(Owner::Terminal(_, true)) => {}
            Some(Owner::Terminal(id, false)) => {
                if let Some(t) = terminals.iter_mut().find(|t| t.terminal == *id) {
                    commands
                        .entry(*id)
                        .or_default()
                        .push((process.pid, process.start_us));
                    if !t.running.contains(&process.name) {
                        t.running.push(process.name.clone());
                    }
                }
            }
            None => others.push(process.clone()),
        }
    }
    let mut git = found.token.clone();
    git.processes = others.iter().map(|p| (p.pid, p.start_us)).collect();
    let token = RemoveToken {
        git,
        agents: agents
            .iter()
            .map(|a| (a.session, busy(a.state), a.tasks.clone()))
            .collect(),
        terminals: terminals
            .iter()
            .map(|t| (t.terminal, commands.remove(&t.terminal).unwrap_or_default()))
            .collect(),
    };
    Ok(WorktreeInspection {
        path: found.path.to_string_lossy().into_owned(),
        branch: found.branch,
        head: found.head,
        main: found.main,
        locked: found.locked,
        changed: found.changed,
        untracked: found.untracked,
        ignored: found.ignored,
        unpushed: found
            .unpushed
            .into_iter()
            .map(|c| UnpushedCommit {
                oid: c.oid,
                subject: c.subject,
            })
            .collect(),
        unpushed_count: found.unpushed_count,
        upstream: match found.upstream {
            Upstream::Detached => WorktreeUpstream::Detached {},
            Upstream::None => WorktreeUpstream::None {},
            Upstream::Gone { name } => WorktreeUpstream::Gone { name },
            Upstream::Tracking {
                name,
                ahead,
                behind,
            } => WorktreeUpstream::Tracking {
                name,
                ahead,
                behind,
            },
        },
        agents,
        terminals,
        // A process tree is one row: an agent's tool servers go with it.
        processes: chasm_worktree::procs::trees(&others, chasm_worktree::procs::parent)
            .into_iter()
            .map(|(p, children)| WorktreeProcess {
                pid: p.pid,
                name: p.name.clone(),
                cwd: p.cwd.to_string_lossy().into_owned(),
                children: children as u32,
            })
            .collect(),
        processes_incomplete: !found.processes_complete,
        token: token.encode(),
    })
}

fn busy(state: WorktreeAgentState) -> bool {
    !matches!(state, WorktreeAgentState::Idle {})
}

/// What changed in `now` since `shown`, before anything is stopped: a new
/// agent, task, terminal or command, an agent that got busy, a new process
/// that isn't theirs, or processes that aren't theirs without
/// `allow_processes`. With nothing of chasm's at work there, files are
/// compared too, as nothing that is stopped could still be writing them.
/// An error if git would refuse to remove it, so nothing is stopped for a
/// removal that can't happen.
pub(crate) fn changes_before_stop(
    shown: &RemoveToken,
    now: &WorktreeInspection,
    allow_processes: bool,
) -> Result<Vec<String>, String> {
    if let Some(reason) = &now.locked {
        let why = if reason.is_empty() {
            String::new()
        } else {
            format!(": {reason}")
        };
        return Err(format!("it is locked{why}; unlock it first"));
    }
    if now.head.is_none() {
        return Err("it has no commit yet, so it couldn't be restored".into());
    }
    let now_token = RemoveToken::decode(&now.token)?;
    let mut changes = Vec::new();
    let at_work = now_token
        .agents
        .iter()
        .any(|(_, busy, tasks)| *busy || !tasks.is_empty())
        || now_token
            .terminals
            .iter()
            .any(|(_, commands)| !commands.is_empty());
    if !at_work {
        // Processes are compared below, as chasm's are told apart there.
        let mut git = now_token.git.clone();
        git.processes = shown.git.processes.clone();
        changes.extend(shown.git.changes(&git));
    }
    for (session, busy, tasks) in &now_token.agents {
        match shown.agents.iter().find(|(s, ..)| s == session) {
            None => changes.push("an agent started in it".to_owned()),
            Some((_, was, shown_tasks)) => {
                if *busy && !was {
                    changes.push("an agent got busy".to_owned());
                }
                if tasks.iter().any(|t| !shown_tasks.contains(t)) {
                    changes.push("an agent started a task".to_owned());
                }
            }
        }
    }
    for (terminal, commands) in &now_token.terminals {
        match shown.terminals.iter().find(|(t, _)| t == terminal) {
            None => changes.push("a terminal opened in it".to_owned()),
            Some((_, shown_commands)) => {
                if commands.iter().any(|c| !shown_commands.contains(c)) {
                    changes.push("a command started in one of its terminals".to_owned());
                }
            }
        }
    }
    for process in &now_token.git.processes {
        if !shown.git.processes.contains(process) {
            changes.push(format!("process {} started in it", process.0));
        }
    }
    if changes.is_empty() && !allow_processes && !now.processes.is_empty() {
        changes.push("processes chasm didn't start are running in it".to_owned());
    }
    Ok(changes)
}

/// Settles the worktree's agents, mid-turn or not, and closes its
/// terminals, in one transaction by the removal `op`; then waits until
/// their runs have ended and nothing is left of them, or `stop` is set.
pub(crate) fn settle_and_close(
    shared: &Arc<Shared>,
    op: chasm_model::ActionId,
    path: &Path,
    stop: &AtomicBool,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), StepError> {
    let sql = |e: rusqlite::Error| StepError::failed(e.to_string());
    if stop.load(Ordering::Relaxed) {
        return Err(stopped("stopped before anything was settled"));
    }
    let now = now_ms();
    let mut effects = Vec::new();
    let mut stops = Vec::new();
    let mut discarded = Vec::new();
    let (settled, closed, inv) = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let inv = inventory(&tx, path).map_err(sql)?;
        let mut settled = Vec::new();
        for agent in inv.agents.iter().filter(|a| !a.settled) {
            // An untouched blank tab goes, as settling it would make it.
            if crate::discard::discard(&tx, agent.session).map_err(sql)? {
                layout::unbind_agent(&tx, agent.session).map_err(sql)?;
                discarded.push(agent.session);
                continue;
            }
            let id = agent.session.to_string();
            disposition::settle(&tx, &id, op, now).map_err(sql)?;
            layout::unbind_agent(&tx, agent.session).map_err(sql)?;
            settled.push(agent.session);
        }
        // A settled agent's run, this removal's or an earlier settle's,
        // is stopped; one that ended takes no restart.
        for agent in &inv.agents {
            let id = agent.session.to_string();
            match &agent.run {
                Some(run) => match stop::request(&tx, &id, run, now).map_err(StepError::failed)? {
                    stop::Requested::Accepted | stop::Requested::Again { completed: false } => {
                        stops.push((id, run.clone()))
                    }
                    stop::Requested::Again { completed: true } | stop::Requested::Ended => {}
                },
                None => {
                    if let Some(run) = &agent.last_run {
                        stop::take_restart(&tx, &id, run).map_err(sql)?;
                    }
                }
            }
        }
        let mut closed = Vec::new();
        for term in inv.terminals.iter().filter(|t| t.open) {
            terminal::mark_closed(&tx, term.terminal, now, &mut effects).map_err(sql)?;
            layout::unbind(&tx, term.terminal).map_err(sql)?;
            closed.push(term.terminal);
        }
        tx.commit().map_err(sql)?;
        (settled, closed, inv)
    };
    // What runs of theirs, by identity: a process the runs' own cleanup
    // can't tell is theirs (a platform binary hides its environment) is
    // killed once they have ended.
    let doomed: Vec<(i32, u64)> = owners(shared, &inv)
        .into_keys()
        .filter_map(|pid| procs::proc_info(pid).map(|p| (pid, p.start_us)))
        .collect();
    if !settled.is_empty() || !closed.is_empty() {
        on_line(&format!(
            "settling {} agent{}, closing {} terminal{}",
            settled.len(),
            if settled.len() == 1 { "" } else { "s" },
            closed.len(),
            if closed.len() == 1 { "" } else { "s" },
        ));
    }
    crate::discard::forget(shared, &discarded, false);
    for session in &settled {
        shared.publish(GlobalMsg::Disposition(*session));
        // Settling ended its heartbeats.
        shared.engine().control_changed(&session.to_string());
    }
    for (session, run) in &stops {
        stop::requested(shared, session, run);
    }
    for terminal in &closed {
        shared.publish(GlobalMsg::Terminal(*terminal));
    }
    if !closed.is_empty() {
        shared.publish(GlobalMsg::ClosedTerminals);
    }
    for effect in effects {
        terminal::apply(shared, effect);
    }
    if !settled.is_empty() || !closed.is_empty() || !discarded.is_empty() {
        shared.publish(GlobalMsg::Workspace);
    }
    drain(shared, &inv, &doomed, stop)
}

fn stopped(message: &str) -> StepError {
    StepError {
        kind: FailKind::Stopped,
        message: message.to_owned(),
        exit_code: None,
    }
}

/// Waits until the agents' stops have completed and the terminals' runs
/// have ended with nothing left of them, then kills what is left of
/// `doomed`, the processes that were theirs.
fn drain(
    shared: &Shared,
    inv: &Inventory,
    doomed: &[(i32, u64)],
    stop: &AtomicBool,
) -> Result<(), StepError> {
    let failed = |e: String| StepError::failed(e);
    let deadline = Instant::now() + DRAIN_TIMEOUT;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped(
                "stopped while its agents and terminals were stopping",
            ));
        }
        let mut waiting = Vec::new();
        for agent in &inv.agents {
            let id = agent.session.to_string();
            let pending = shared
                .with_db(|db| stop::pending(db, &id))
                .map_err(|e| failed(e.to_string()))?;
            if pending.is_some() {
                waiting.push(format!("agent {id}"));
                continue;
            }
            // An ended run's leftovers, which no stop was asked for.
            if let Some(run) = &agent.last_run
                && !stop::leftovers(shared, &id, run).map_err(failed)?
            {
                waiting.push(format!("agent {id}"));
            }
        }
        for term in inv.terminals.iter().filter(|t| !t.ended || t.open) {
            let id = term.terminal.to_string();
            let ended = shared
                .with_db(|db| seal::ended(db, &id, &term.run))
                .map_err(|e| failed(e.to_string()))?
                .is_some();
            if !ended || !stop::leftovers(shared, &id, &term.run).map_err(failed)? {
                waiting.push(format!("terminal {id}"));
            }
        }
        if waiting.is_empty() {
            for &(pid, start_us) in doomed {
                if procs::proc_info(pid).is_some_and(|p| !p.zombie && p.start_us == start_us) {
                    // SAFETY: a process of this user, by pid and start time.
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                    waiting.push(format!("process {pid}"));
                }
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(StepError {
                kind: FailKind::TimedOut,
                message: format!(
                    "{} didn't stop in {}s",
                    waiting.join(", "),
                    DRAIN_TIMEOUT.as_secs()
                ),
                exit_code: None,
            });
        }
        thread::sleep(DRAIN_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reopen_through_a_link_into_a_worktree_being_removed_starts_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (mine, other) = (root.join("mine"), root.join("other"));
        std::fs::create_dir_all(other.join("src")).unwrap();
        std::fs::create_dir(&mine).unwrap();
        std::os::unix::fs::symlink(&other, mine.join("link")).unwrap();
        let db = crate::db::open(&root.join(crate::db::DB_FILE)).unwrap();
        db.execute(
            "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
             started_at, updated_at, path) \
             VALUES ('r', 'remove', 'p', 'running', '{}', '{}', 0, 0, 0, ?1)",
            [other.to_string_lossy()],
        )
        .unwrap();
        let reopen = Action::ReopenTerminal {
            terminal: TerminalId(ulid::Ulid::generate()),
            expected_run: chasm_model::RunSeq(1),
            fallback_to_worktree: false,
        };
        let through = mine.join("link/src");
        let dirs = starts_in(
            &db,
            &reopen,
            None,
            None,
            false,
            Some(&through.to_string_lossy()),
        )
        .unwrap();
        assert_eq!(dirs, [other.join("src")]);
        assert!(fenced(&db, &dirs[0]).unwrap());
    }
}
