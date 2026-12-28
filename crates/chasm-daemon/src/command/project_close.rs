use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::str::FromStr;

use chasm_model::{RunSeq, TerminalId};
use chasm_protocol::layout::{Binding, WorktreeLayout};
use chasm_protocol::{ProjectClosePlan, ProjectCloseTab, ProjectId, project_close_command};
use rusqlite::Row;

use super::*;
use crate::session::CloseEvidence;

#[derive(PartialEq, Eq, Hash)]
struct Agent {
    id: SessionId,
    cwd: String,
    profile: String,
}

#[derive(Default)]
pub(super) struct Owners {
    agents: HashMap<Agent, Option<ProjectId>>,
    catalog: Vec<CatalogEntry>,
}

type CatalogEntry = (String, String, Option<String>, String, Option<String>);

fn catalog(db: &Connection) -> rusqlite::Result<Vec<CatalogEntry>> {
    db.prepare_cached(
        "SELECT project_id, root, common_git_dir, kind, profile_id
         FROM projects ORDER BY project_id",
    )?
    .query_map([], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?
    .collect()
}

fn id<T: FromStr>(row: &Row, column: usize) -> rusqlite::Result<T> {
    let value: String = row.get(column)?;
    value
        .parse()
        .map_err(|_| rusqlite::Error::InvalidColumnName(value))
}

fn awake_agents(db: &Connection, profile: Option<&str>) -> rusqlite::Result<Vec<Agent>> {
    db.prepare_cached(&format!(
        "SELECT s.session_id, s.cwd, s.profile_id FROM sessions s
         LEFT JOIN dispositions d USING (session_id)
         WHERE {} AND (d.kind IS NULL OR d.kind = 'awake')
           AND (?1 IS NULL OR s.profile_id = ?1)",
        crate::role::ORDINARY
    ))?
    .query_map([profile], |row| {
        Ok(Agent {
            id: id(row, 0)?,
            cwd: row.get(1)?,
            profile: row.get(2)?,
        })
    })?
    .collect()
}

pub(super) fn prepare(shared: &Shared, keep: Option<&[ProjectId]>) -> Result<Owners, String> {
    let (agents, catalog) = {
        let db = shared.db();
        if let Some(projects) = keep
            && crate::sidebar::closed(&db, projects)
                .map_err(|e| e.to_string())?
                .is_empty()
        {
            return Ok(Owners::default());
        }
        (
            awake_agents(&db, None).map_err(|e| e.to_string())?,
            catalog(&db).map_err(|e| e.to_string())?,
        )
    };
    let owners = crate::layout::projects_of_dirs(
        shared,
        agents.iter().map(|a| (a.cwd.as_str(), a.profile.as_str())),
    )?;
    Ok(Owners {
        agents: agents.into_iter().zip(owners).collect(),
        catalog,
    })
}

pub(super) struct PreparedClose {
    owners: Owners,
    agents: HashMap<SessionId, ObservedAgent>,
}

struct ObservedAgent {
    run: Option<String>,
    writes: i64,
}

pub(super) fn prepare_close(
    shared: &Shared,
    plan: &ProjectClosePlan,
) -> Result<PreparedClose, String> {
    let owners = prepare(shared, None)?;
    let mut agents = HashMap::new();
    for &id in plan.agents.iter().chain(&plan.side_chats) {
        let session = id.to_string();
        let (run, writes) = {
            let db = shared.db();
            let run = session_row(&db, &session)
                .map_err(|e| e.to_string())?
                .and_then(|(_, run)| run);
            let writes = crate::idle_stop::writes_mark(&db, &session).map_err(|e| e.to_string())?;
            (run, writes)
        };
        if run.is_some()
            && let Err(error) = shared.engine().live(&session)
            && session_row(&shared.db(), &session)
                .map_err(|e| e.to_string())?
                .is_some()
        {
            return Err(error);
        }
        agents.insert(id, ObservedAgent { run, writes });
    }
    Ok(PreparedClose { owners, agents })
}

/// A placed agent goes with its tab. The prepared git ownership is only
/// valid for the same session, directory and profile.
fn agents_by_project<'a>(
    tx: &Connection,
    layouts: &'a [WorktreeLayout],
    owners: &'a Owners,
    profile: Option<&str>,
) -> rusqlite::Result<(HashMap<SessionId, &'a ProjectId>, bool)> {
    let bound: HashMap<_, _> = layouts
        .iter()
        .flat_map(|l| {
            l.bindings().into_iter().filter_map(|b| match b {
                Binding::Agent { session } => Some((*session, &l.worktree.project)),
                Binding::Terminal { .. } => None,
            })
        })
        .collect();
    let mut agents = HashMap::new();
    let catalog_matches = catalog(tx)? == owners.catalog;
    let mut unresolved = false;
    for agent in awake_agents(tx, profile)? {
        let project = bound.get(&agent.id).copied().map(Some).or_else(|| {
            if catalog_matches {
                owners.agents.get(&agent).map(Option::as_ref)
            } else {
                None
            }
        });
        match project {
            Some(Some(project)) => {
                agents.insert(agent.id, project);
            }
            Some(None) => {}
            None => unresolved = true,
        }
    }
    Ok((agents, unresolved))
}

fn live_shells(
    tx: &Connection,
    project: &ProjectId,
) -> rusqlite::Result<Vec<(TerminalId, RunSeq)>> {
    tx.prepare_cached(
        "SELECT t.terminal_id, t.current_run FROM terminals t
         LEFT JOIN runs r ON r.session_id = t.terminal_id AND r.run_id = t.current_run
         WHERE t.project_id = ?1 AND t.closed_at IS NULL AND t.kind = 'shell'
           AND NOT t.one_shot AND r.end_reason IS NULL",
    )?
    .query_map([&project.0], |row| {
        Ok((id(row, 0)?, terminal::parse_run(&row.get::<_, String>(1)?)?))
    })?
    .collect()
}

fn side_chats(tx: &Connection, agents: &[SessionId]) -> rusqlite::Result<Vec<SessionId>> {
    let mut sides = Vec::new();
    for agent in agents {
        for side in crate::side_chat::unarchived(tx, *agent)? {
            sides.push(
                side.parse()
                    .map_err(|_| rusqlite::Error::InvalidColumnName(side))?,
            );
        }
    }
    Ok(sides)
}

/// Automatic keeps are backed by work that still exists in the same
/// transaction. A request queued before close cannot keep its old work.
pub(super) fn keep(env: Env<'_>, owners: &Owners, projects: &[ProjectId]) -> rusqlite::Result<()> {
    let tx = env.tx;
    let closed = crate::sidebar::closed(tx, projects)?;
    if closed.is_empty() {
        return crate::sidebar::keep(tx, projects);
    }
    let layouts = crate::layout::layouts(tx)?;
    let profile = crate::profile::active(tx, env.config)?;
    let (agents, _) = agents_by_project(tx, &layouts, owners, Some(&profile))?;
    let mut live: HashSet<_> = agents.into_values().collect();
    live.extend(layouts.iter().filter_map(|l| {
        l.bindings()
            .iter()
            .any(|b| matches!(b, Binding::Terminal { .. }))
            .then_some(&l.worktree.project)
    }));
    let mut keep = Vec::new();
    for project in projects {
        if !closed.contains(project)
            || live.contains(project)
            || !live_shells(tx, project)?.is_empty()
        {
            keep.push(project.clone());
        }
    }
    crate::sidebar::keep(tx, &keep)
}

pub(super) fn remove_empty(
    env: Env<'_>,
    owners: &Owners,
    project: &ProjectId,
) -> rusqlite::Result<ActResult> {
    let tx = env.tx;
    let profile = crate::profile::active(tx, env.config)?;
    let layouts = crate::layout::layouts(tx)?;
    let (agents, unresolved) = agents_by_project(tx, &layouts, owners, Some(&profile))?;
    if unresolved {
        return Ok(rejected(Rejection::InProgress {}));
    }
    if agents.into_values().any(|owner| owner == project)
        || layouts.iter().any(|l| {
            &l.worktree.project == project
                && l.bindings()
                    .iter()
                    .any(|b| matches!(b, Binding::Terminal { .. }))
        })
        || !live_shells(tx, project)?.is_empty()
    {
        return Ok(rejected(Rejection::ProjectCloseChanged {}));
    }
    crate::sidebar::remove(tx, project)?;
    Ok(done())
}

fn same<T: Eq + Hash>(expected: &[T], actual: Vec<T>) -> bool {
    expected.len() == actual.len()
        && expected.iter().collect::<HashSet<_>>() == actual.iter().collect()
}

/// Checks activity against what the window saw. A turn or command that
/// already ended leaves nothing else to confirm.
fn activity_changed(
    env: Env<'_>,
    observed: HashMap<SessionId, ObservedAgent>,
    evidence: &HashMap<String, CloseEvidence>,
    plan: &ProjectClosePlan,
) -> rusqlite::Result<Option<Rejection>> {
    let tx = env.tx;
    for (id, seen) in observed {
        let session = id.to_string();
        let run = session_row(tx, &session)?.and_then(|(_, run)| run);
        if run != seen.run || crate::idle_stop::writes_mark(tx, &session)? != seen.writes {
            return Ok(Some(Rejection::InProgress {}));
        }
        let Some(run) = run else { continue };
        if seal::ended(tx, &session, &run)?.is_some() {
            continue;
        }
        let Some(evidence) = evidence.get(&session) else {
            return Ok(Some(Rejection::InProgress {}));
        };
        let reviewed_requests = plan
            .open_requests
            .iter()
            .filter_map(|(agent, request)| (*agent == id).then_some(request));
        if evidence.activity.is_some() && !evidence.open_requests.iter().eq(reviewed_requests) {
            return Ok(Some(Rejection::ProjectCloseChanged {}));
        }
        // A reply commits before the shim writes it and the projector
        // removes its request. Check that gap inside the close transaction.
        for request in &evidence.open_requests {
            let intent = IntentId::approve(&session, &request.run.to_string(), &request.provider);
            if tx
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM outbox WHERE intent_id = ?1
                 AND status IN ('pending', 'written', 'uncertain'))",
                )?
                .query_row([intent], |row| row.get::<_, bool>(0))?
            {
                return Ok(Some(Rejection::ProjectCloseChanged {}));
            }
        }
        let expected = plan
            .active_agents
            .iter()
            .find_map(|(agent, activity)| (*agent == id).then_some(*activity));
        if let Some(activity) = evidence.activity {
            if Some(activity) != expected {
                return Ok(Some(Rejection::ProjectCloseChanged {}));
            }
        } else {
            let pending = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM outbox WHERE session_id = ?1 AND run_id = ?2
                 AND status = 'pending' AND kind IN ('user', 'raw'))",
                params![session, run],
                |r| r.get::<_, bool>(0),
            )?;
            if pending || crate::scheduler::in_flight(tx, &session, &run, evidence.last_turn)? {
                return Ok(Some(Rejection::ProjectCloseChanged {}));
            }
        }
    }
    for &(terminal, run) in plan.shells.iter().chain(&plan.tab_terminals) {
        let key = (terminal.to_string(), run.0.to_string());
        if let Some(command) = env
            .st
            .runs
            .get(&key)
            .and_then(|status| status.fg.as_deref())
            .and_then(project_close_command)
            && seal::ended(tx, &key.0, &key.1)?.is_none()
            && !plan
                .foreground_commands
                .iter()
                .any(|(id, name)| *id == terminal && name == command)
        {
            return Ok(Some(Rejection::ProjectCloseChanged {}));
        }
    }
    Ok(None)
}

pub(super) fn close(
    env: Env<'_>,
    fx: &mut Effects,
    prepared: PreparedClose,
    evidence: &HashMap<String, CloseEvidence>,
    project: &ProjectId,
    plan: &ProjectClosePlan,
) -> rusqlite::Result<ActResult> {
    let tx = env.tx;
    let profile = crate::profile::active(tx, env.config)?;
    let layouts = crate::layout::layouts(tx)?;
    let (agents, unresolved) = agents_by_project(tx, &layouts, &prepared.owners, Some(&profile))?;
    let agents = agents
        .into_iter()
        .filter_map(|(id, owner)| (owner == project).then_some(id))
        .collect();
    let project_layouts = layouts.iter().filter(|l| &l.worktree.project == project);
    let tabs: Vec<_> = project_layouts
        .flat_map(|l| {
            l.windows.iter().map(|w| ProjectCloseTab {
                worktree: l.worktree.clone(),
                window: w.id,
                panes: w
                    .root
                    .leaves()
                    .into_iter()
                    .map(|(p, b)| (p, b.clone()))
                    .collect(),
            })
        })
        .collect();
    let bound: HashSet<_> = tabs
        .iter()
        .flat_map(|tab| &tab.panes)
        .filter_map(|(_, binding)| match binding {
            Binding::Terminal { terminal } => Some(*terminal),
            Binding::Agent { .. } => None,
        })
        .collect();
    let mut tab_terminals = Vec::new();
    let mut run = tx.prepare_cached(
        "SELECT current_run FROM terminals WHERE terminal_id = ?1 AND closed_at IS NULL",
    )?;
    for terminal in &bound {
        let current: Option<String> = run
            .query_row([terminal.to_string()], |r| r.get(0))
            .optional()?;
        let Some(current) = current else {
            return Ok(rejected(Rejection::ProjectCloseChanged {}));
        };
        tab_terminals.push((*terminal, terminal::parse_run(&current)?));
    }
    let shells = live_shells(tx, project)?
        .into_iter()
        .filter(|(id, _)| !bound.contains(id))
        .collect();
    if unresolved {
        return Ok(rejected(Rejection::InProgress {}));
    }
    if !same(&plan.agents, agents)
        || !same(&plan.side_chats, side_chats(tx, &plan.agents)?)
        || !same(&plan.tabs, tabs)
        || !same(&plan.shells, shells)
        || !same(&plan.tab_terminals, tab_terminals)
    {
        return Ok(rejected(Rejection::ProjectCloseChanged {}));
    }

    if let Some(reason) = activity_changed(env, prepared.agents, evidence, plan)? {
        return Ok(rejected(reason));
    }
    for &agent in &plan.agents {
        let result = session::archive(env, fx, agent, true)?;
        if matches!(result, ActResult::Rejected { .. }) {
            return Ok(result);
        }
    }
    let result = crate::layout::close_project(tx, project)?;
    if matches!(result, ActResult::Rejected { .. }) {
        return Ok(result);
    }
    for &(terminal, _) in plan.tab_terminals.iter().chain(&plan.shells) {
        terminal::mark_closed(tx, terminal, env.now, &mut fx.terminals)?;
    }
    crate::sidebar::remove(tx, project)?;
    Ok(done())
}

#[cfg(test)]
mod tests {
    use chasm_protocol::ProjectCloseActivity;

    use super::*;

    #[test]
    fn close_checks_latest_evidence_and_prompts_dispatched_after_a_confirmed_turn() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("chasm.sqlite")).unwrap();
        let id = SessionId(ulid::Ulid::generate());
        let session = id.to_string();
        insert_session(&db, id, "default", "/", Harness::Claude, false, 0).unwrap();
        db.execute("UPDATE sessions SET current_run = '1'", [])
            .unwrap();
        let plan = ProjectClosePlan {
            agents: vec![id],
            active_agents: vec![(id, ProjectCloseActivity::Working { since_ms: Some(1) })],
            ..Default::default()
        };
        let env = Env {
            tx: &db,
            st: &State::default(),
            worktree_ops: &Default::default(),
            steps: &Default::default(),
            action_id: chasm_client::new_action_id(),
            live: &LiveState::default(),
            now: 0,
            config: &Default::default(),
            resuming: false,
        };
        let prepared = |writes| {
            HashMap::from([(
                id,
                ObservedAgent {
                    run: Some("1".into()),
                    writes,
                },
            )])
        };
        let changed = Some(Rejection::ProjectCloseChanged {});
        let mut latest = HashMap::from([(session.clone(), CloseEvidence::default())]);
        let before_wait = prepared(0);
        latest.get_mut(&session).unwrap().activity =
            Some(ProjectCloseActivity::Waiting { since_ms: Some(2) });
        assert_eq!(
            activity_changed(env, before_wait, &latest, &plan).unwrap(),
            changed
        );

        latest.get_mut(&session).unwrap().activity = None;
        assert_eq!(
            activity_changed(env, prepared(0), &latest, &plan).unwrap(),
            None
        );

        db.execute(
            "INSERT INTO outbox (intent_id, session_id, run_id, req_id, kind, payload, status, created_at, seq)
             VALUES ('next', ?1, '1', zeroblob(16), 'user', '', 'written', 0, 1)",
            [&session],
        ).unwrap();
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, run, intent_id, wait_turn, queued_at)
             VALUES ('a', ?1, '', 'queue', 'dispatched', '1', 'next', '', 0)",
            [&session],
        ).unwrap();
        assert_eq!(
            activity_changed(env, prepared(1), &latest, &plan).unwrap(),
            changed
        );
    }

    /// Closing a project neither lists nor archives side chats and
    /// automations' runs, and none of them keeps it in the sidebar.
    #[test]
    fn only_ordinary_chats_close_with_a_project() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("chasm.sqlite")).unwrap();
        let chat = SessionId(ulid::Ulid::generate());
        for (id, role) in [
            (chat, SessionRole::Ordinary {}),
            (
                SessionId(ulid::Ulid::generate()),
                SessionRole::SideChat { of: chat },
            ),
            (
                SessionId(ulid::Ulid::generate()),
                SessionRole::AutomationRun {},
            ),
        ] {
            let row = (id, "default", "/");
            insert_with_role(&db, row, role, Harness::Claude, false, 0).unwrap();
        }
        let agents = awake_agents(&db, None).unwrap();
        assert_eq!(agents.iter().map(|a| a.id).collect::<Vec<_>>(), [chat]);
    }
}
