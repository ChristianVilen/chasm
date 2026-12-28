//! What removing a worktree does beside git: the fence against new starts
//! in it, its agents and terminals as the remove dialog shows them, and
//! archiving and closing them before the removal checks the worktree.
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
//! stopped with them; the rest are left running and listed apart. A
//! terminal's commands are every member of its run but its shells waiting
//! at a prompt (its own, one started in it and their prompts' workers),
//! wherever they work, short of prompt helpers ([`prompt_helper`]) and the
//! command asking ([`asking`]). An agent's tasks leave out that command
//! likewise ([`asking_task`]): Claude lists even a foreground one as a task
//! once it has run about 3 s. The
//! token a client passes back is [`RemoveToken`]: the git token with only
//! those other processes, and the agents and terminals shown. So a
//! process of chasm's left after they are stopped is new to the check
//! that follows, and stops the removal.
//!
//! Before stopping anything, the removal compares the worktree's agents
//! and terminals with the token: one that appeared, an agent that got
//! busy or had a prompt queued, asks again. Files aren't compared then: an agent mid-turn writes
//! them until it is stopped, and the check after it compares them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chasm_model::{
    ItemBody, SessionId, TaskId, TaskKind, TaskState, TaskStatus, TerminalId, TurnState,
};
use chasm_protocol::{
    Action, Hold, JobOwner, MergeEvidence, PrHead, PrState, ProjectId, SessionRole, UnpushedCommit,
    WorktreeAgent, WorktreeAgentState, WorktreeInspection, WorktreeProcess, WorktreeTerminal,
    WorktreeUpstream,
};
use chasm_run::session_dir::{self, CHILD, ChildInfo};
use chasm_run::{procs, run_dir, sample};
use chasm_worktree::inspect::{Inspection, Upstream};
use chasm_worktree::merge;
use chasm_worktree::{FailKind, StepError, Token};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::jobs::classify;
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

/// Whether a running removal, or a rewind or undo putting files back, holds
/// the directory of `session` ([`fenced`]).
pub(crate) fn holds_session(tx: &Connection, session: &str) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    let cwd: Option<String> = crate::session_row::cwd(tx, session).optional()?;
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
        crate::session_row::cwd(tx, &session.to_string())
            .optional()
            .map(|cwd| cwd.map(PathBuf::from))
    };
    // A message to an automation's run waits for the fence to go
    // ([`holds_session`]), and has the worktree brought back then.
    if let Action::Send { session, .. }
    | Action::SendReview { session, .. }
    | Action::Resend { session, .. }
    | Action::SendQueuedNow { session, .. } = action
        && crate::automation::tree::has_one(tx, *session)?
    {
        return Ok(Vec::new());
    }
    Ok(match action {
        Action::NewSession { .. }
        | Action::ForkSession { .. }
        | Action::StartSideChat { .. }
        | Action::HandOver { .. } => allocated.map(PathBuf::from).into_iter().collect(),
        Action::Send { session, .. }
        | Action::SendReview { session, .. }
        | Action::Resend { session, .. }
        | Action::SendQueuedNow { session, .. }
        | Action::Restore { session }
        | Action::UndoArchive { session, .. }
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
                reopen.map(|cwd| chasm_core::os::canonicalize(cwd).unwrap_or_else(|_| cwd.into()));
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
    /// The agents shown, as each was.
    pub agents: Vec<ShownAgent>,
    /// The terminals shown, and the commands running in each, by pid and
    /// start time.
    pub terminals: Vec<(TerminalId, Vec<(i32, u64)>)>,
    /// Who asked for the inspection. The removal's own checks leave it out
    /// of what its terminal or agent runs too, so they compare like with
    /// like.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<Caller>,
}

/// The process asking for an inspection, by pid and start time.
pub(crate) type Caller = (i32, u64);

/// An agent as an inspection showed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShownAgent {
    pub session: SessionId,
    /// Mid-turn or waiting on a request.
    pub busy: bool,
    /// Its running tasks.
    pub tasks: Vec<String>,
    /// The actions that queued its queued prompts.
    pub queued: Vec<String>,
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
    role: SessionRole,
    archived: bool,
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

/// The worktree's agents and terminals, archived and closed ones included.
struct Inventory {
    agents: Vec<Agent>,
    terminals: Vec<Term>,
}

fn inventory(db: &Connection, path: &Path) -> rusqlite::Result<Inventory> {
    let mut agents = Vec::new();
    let rows: Vec<(String, String, Option<String>, SessionRole)> = db
        .prepare(
            "SELECT session_id, cwd, current_run, side_chat_of, automation_run FROM sessions \
             ORDER BY created_at",
        )?
        .query_map([], |r| {
            let role = crate::role::of_row(r, 3)?;
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, role))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (id, cwd, run, role) in rows {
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
            role,
            archived: disposition::is_archived(db, &id)?,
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
    Agent(SessionId),
    /// A terminal; `true` for its shell itself.
    Terminal(TerminalId, bool),
}

/// The processes of the inventory's runs, by pid. An agent's ended run
/// counts: what is left of it is its.
fn owners(shared: &Shared, inv: &Inventory) -> HashMap<i32, Owner> {
    members_of(shared, inv).0
}

/// [`owners`], and whether every live terminal run's members could be
/// read: one that couldn't may run a command anywhere.
fn members_of(shared: &Shared, inv: &Inventory) -> (HashMap<i32, Owner>, bool) {
    let mut owners = HashMap::new();
    let mut complete = true;
    let mut add = |id: String, run: &str, live: bool, owner: &dyn Fn(bool) -> Owner| {
        let child: Option<ChildInfo> =
            session_dir::read_json(&run_dir(&shared.paths, &id, run), CHILD)
                .ok()
                .flatten();
        let members = child
            .as_ref()
            .map(|child| (child.pid, procs::run_members(child)));
        match members {
            Some((child, Ok(pids))) => {
                for pid in pids {
                    owners.insert(pid, owner(pid == child));
                }
            }
            _ => complete &= !live,
        }
    };
    for agent in &inv.agents {
        if let Some(run) = &agent.last_run {
            let session = agent.session;
            add(session.to_string(), run, false, &|_| Owner::Agent(session));
        }
    }
    for term in &inv.terminals {
        let terminal = term.terminal;
        add(terminal.to_string(), &term.run, !term.ended, &|shell| {
            Owner::Terminal(terminal, shell)
        });
    }
    (owners, complete)
}

/// Whether the process `name` names is a shell: a terminal whose shell
/// `exec`ed a command runs that command in the shell's place.
fn is_shell(name: &str) -> bool {
    let known = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let name = name.trim_start_matches('-');
    known
        .lines()
        .filter_map(|line| line.trim().rsplit('/').next())
        .chain([
            "sh", "bash", "zsh", "fish", "nu", "dash", "ksh", "tcsh", "csh",
        ])
        .any(|shell| !shell.is_empty() && shell == name)
}

/// How long reading merge evidence from the repository may take.
const EVIDENCE_TIMEOUT: Duration = Duration::from_secs(5);

/// Where the commits of `found`, a worktree of `project`, are published:
/// its branch's pull request as last looked up, and the remote-tracking
/// ref of that pull request's base, else of the base remote's default
/// branch. None on a detached HEAD or without a commit.
pub(crate) fn merge_evidence(
    shared: &Shared,
    project: &ProjectId,
    found: &Inspection,
) -> Option<MergeEvidence> {
    let (branch, head) = (found.branch.as_deref()?, found.head.as_deref()?);
    let tools = crate::worktree::tools(shared).ok()?;
    let refs = chasm_catalog::github::Refs::read(
        &tools,
        shared.settings.hosts(),
        &found.path,
        EVIDENCE_TIMEOUT,
    )
    .ok();
    let deadline = std::time::Instant::now() + EVIDENCE_TIMEOUT;
    evidence(
        shared,
        &tools,
        refs.as_ref(),
        Checkout {
            project,
            path: &found.path,
            branch,
            head,
        },
        deadline,
    )
}

/// A worktree of `project` at `path`, on `branch` at `head`.
pub(crate) struct Checkout<'a> {
    pub project: &'a ProjectId,
    pub path: &'a Path,
    pub branch: &'a str,
    pub head: &'a str,
}

/// [`merge_evidence`] of `checkout`, from the repository's `refs` as read;
/// git stopped at `deadline`.
pub(crate) fn evidence(
    shared: &Shared,
    tools: &chasm_catalog::Tools,
    refs: Option<&chasm_catalog::github::Refs>,
    checkout: Checkout<'_>,
    deadline: std::time::Instant,
) -> Option<MergeEvidence> {
    let Checkout {
        project,
        path,
        branch,
        head,
    } = checkout;
    let pr = refs.and_then(|refs| {
        let target = refs.target(branch)?;
        shared
            .with_db(|db| {
                Ok::<_, ()>(crate::publish::pr::answer(
                    &shared.publisher.gh,
                    db,
                    project,
                    &target.lookup,
                ))
            })
            .ok()?
    });
    // Only a merged one's head is evidence.
    let pr_head = pr
        .as_ref()
        .filter(|pr| pr.state == PrState::Merged)
        .and_then(|pr| {
            let sha = pr.head_sha.as_deref()?;
            Some(match merge::pr_head(tools, path, head, sha, deadline)? {
                merge::PrHead::At => PrHead::At {},
                merge::PrHead::Below => PrHead::Below {},
                merge::PrHead::Differs => PrHead::Differs {},
            })
        });
    let base = refs.and_then(|refs| {
        let short = match pr.as_ref().and_then(|p| p.base.as_ref()) {
            Some(base) => {
                let host = (pr.as_ref())
                    .and_then(|p| p.url.strip_prefix("https://")?.split('/').next())
                    .unwrap_or(chasm_catalog::github::GITHUB_COM);
                let repo = chasm_catalog::github::Repo::on(host, &base.owner, &base.name);
                format!("{}/{}", refs.remote_for(&repo)?, base.branch)
            }
            None => {
                let (remote, _) = refs.base()?;
                format!("{remote}/{}", refs.default_branch(remote)?)
            }
        };
        // By object ID: only a remote-tracking ref git has counts.
        let oid = refs.oid(&format!("refs/remotes/{short}"))?.to_owned();
        Some((short, oid))
    });
    let in_base = base
        .as_ref()
        .and_then(|(_, oid)| merge::is_ancestor(tools, path, head, oid, deadline));
    let base_ref = base.map(|(short, _)| short);
    Some(MergeEvidence {
        pr,
        pr_head,
        base_ref,
        in_base,
    })
}

/// chasm's agents and terminals in the worktree at `path`, and the
/// processes of their runs.
pub(crate) struct Chasm {
    pub(crate) agents: Vec<WorktreeAgent>,
    /// Each agent's queued prompts, by the action that queued them.
    queues: Vec<Vec<String>>,
    pub(crate) terminals: Vec<WorktreeTerminal>,
    /// What each terminal runs besides its shell.
    commands: HashMap<TerminalId, Vec<(i32, u64)>>,
    owners: HashMap<i32, Owner>,
    /// Every live terminal run's processes could be read.
    pub(crate) members_complete: bool,
}

/// The program names of helpers a shell's prompt keeps running in the
/// background. They are named one by one: gitstatusd is orphaned, in a
/// process group whose leader ended, exactly as `( (server; true) & )`
/// leaves a server the user started, so no process state tells a helper
/// from a job.
const PROMPT_HELPERS: &[&str] = &["gitstatusd"];

/// Whether a terminal's process `name` is its prompt's helper, and so is no
/// work of the user's. A downloaded gitstatusd is named for its platform,
/// as `gitstatusd-linux-x86_64`.
fn prompt_helper(name: &str) -> bool {
    PROMPT_HELPERS.iter().any(|helper| {
        name.strip_prefix(helper)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    })
}

/// `caller` and its ancestors in the terminal or agent it runs in, by pid:
/// the command that asks isn't work that removing the worktree interrupts.
/// Empty if it is gone or `owners` doesn't have it.
fn asking(caller: Option<Caller>, owners: &HashMap<i32, Owner>) -> HashSet<i32> {
    asking_in(caller, owners, |pid| {
        sample::proc(pid).map(|p| (p.ppid, p.start_us))
    })
}

/// [`asking`], with `read` giving a process's parent and start time.
fn asking_in(
    caller: Option<Caller>,
    owners: &HashMap<i32, Owner>,
    read: impl Fn(i32) -> Option<(i32, u64)>,
) -> HashSet<i32> {
    let mut found = HashSet::new();
    let home_of = |pid| {
        owners.get(&pid).map(|owner| match owner {
            Owner::Agent(session) => JobOwner::Agent { session: *session },
            Owner::Terminal(terminal, _) => JobOwner::Terminal {
                terminal: *terminal,
            },
        })
    };
    let Some((mut pid, start_us)) = caller else {
        return found;
    };
    let Some(home) = home_of(pid) else {
        return found;
    };
    if read(pid).is_none_or(|(_, start)| start != start_us) {
        return found;
    }
    while home_of(pid).as_ref() == Some(&home) && found.insert(pid) {
        let Some((parent, _)) = read(pid) else { break };
        pid = parent;
    }
    found
}

/// Which of `tasks`, those of `session`'s agent, is the command the
/// processes `asking` are part of: the only running one whose tool call ran
/// what one of them runs. With two alike, one may be other work, so neither.
fn asking_task(
    shared: &Shared,
    session: SessionId,
    tasks: &[TaskState],
    asking: &HashSet<i32>,
) -> Result<Option<TaskId>, String> {
    let Ok(mut args) = sample::ArgsReader::new() else {
        return Ok(None);
    };
    let commands: HashSet<String> = (asking.iter())
        .filter_map(|&pid| args.args(pid))
        .map(|args| classify::whole_command(&args))
        .collect();
    let mut found = None;
    for task in tasks {
        if task.status != TaskStatus::Running || task.kind != TaskKind::Bash {
            continue;
        }
        let Some(item) = task.item.clone() else {
            continue;
        };
        let item = shared.engine().item(&session.to_string(), item)?;
        let Some(ItemBody::ToolCall { input, .. }) = item.map(|i| i.body) else {
            continue;
        };
        let ran = input["command"].as_str().map(classify::one_line);
        if ran.is_some_and(|ran| commands.contains(&ran))
            && found.replace(task.id.clone()).is_some()
        {
            return Ok(None);
        }
    }
    Ok(found)
}

/// What chasm has in the worktree at `path`, without the command `caller`
/// is part of.
pub(crate) fn chasm_in(
    shared: &Shared,
    path: &Path,
    caller: Option<Caller>,
) -> Result<Chasm, String> {
    let inv = shared
        .with_db(|db| inventory(db, path))
        .map_err(|e| e.to_string())?;
    let (owners, members_complete) = members_of(shared, &inv);
    let asking = asking(caller, &owners);
    let asking_agent = match caller.and_then(|(pid, _)| owners.get(&pid)) {
        Some(Owner::Agent(session)) if !asking.is_empty() => Some(*session),
        _ => None,
    };
    let mut agents = Vec::new();
    // Each agent's queued prompts, by the action that queued them.
    let mut queues = Vec::new();
    for agent in inv.agents.iter().filter(|a| !a.archived) {
        let id = agent.session.to_string();
        let live = shared
            .engine()
            .live(&id)
            .map_err(|e| format!("cannot read agent {}: {e}", agent.session))?;
        let (queued, seen, finish) = shared
            .with_db(|db| {
                Ok::<_, rusqlite::Error>((
                    crate::command::queued_actions(db, &id)?,
                    crate::command::seen(db, &id)?,
                    crate::finish::read(db, &id)?,
                ))
            })
            .map_err(|e| format!("cannot read agent {}: {e}", agent.session))?;
        let state = if !live.open_requests.is_empty() {
            WorktreeAgentState::Waiting {}
        } else if matches!(live.turn, TurnState::Running { .. }) {
            WorktreeAgentState::Working {}
        } else {
            WorktreeAgentState::Idle {}
        };
        let own = match asking_agent == Some(agent.session) {
            true => asking_task(shared, agent.session, &live.tasks, &asking)
                .map_err(|e| format!("cannot read agent {}: {e}", agent.session))?,
            false => None,
        };
        let tasks = live
            .tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Running && Some(&t.id) != own.as_ref())
            .map(|t| t.description.clone())
            .collect();
        agents.push(WorktreeAgent {
            session: agent.session,
            state,
            tasks,
            queued: queued.len() as u32,
            // A finish other agents were told of isn't left for the user.
            unseen: crate::publish::unseen(live.last_turn, seen)
                && !finish.is_some_and(|(turn, f)| f.quiet() && Some(turn) == live.last_turn),
            keeps_chat: agent.role == SessionRole::AutomationRun {},
        });
        queues.push(queued);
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
    // What a terminal's run has running besides its shell, wherever it
    // works: `ssh host` or `cd /tmp && vim` is busy too.
    let mut commands: HashMap<TerminalId, Vec<(i32, u64)>> = HashMap::new();
    let mut members: Vec<(i32, TerminalId, bool)> = owners
        .iter()
        .filter_map(|(pid, owner)| match owner {
            Owner::Terminal(id, shell) => Some((*pid, *id, *shell)),
            _ => None,
        })
        .collect();
    members.sort_unstable();
    let mut args = sample::ArgsReader::new().ok();
    for (pid, id, shell) in members {
        if asking.contains(&pid) {
            continue;
        }
        let Some(t) = terminals.iter_mut().find(|t| t.terminal == id) else {
            continue;
        };
        let Some(process) = chasm_worktree::procs::read(pid) else {
            continue;
        };
        // An interactive shell runs nothing itself: what runs in it is a
        // member of its own. Unreadable arguments count it.
        let mut prompt = || {
            (args.as_mut())
                .and_then(|r| r.args(pid))
                .is_some_and(|a| classify::interactive(&a))
        };
        if is_shell(&process.name) && (shell || prompt()) {
            continue;
        }
        if prompt_helper(&process.name) {
            continue;
        }
        commands
            .entry(id)
            .or_default()
            .push((process.pid, process.start_us));
        if !t.running.contains(&process.name) {
            t.running.push(process.name);
        }
    }
    Ok(Chasm {
        agents,
        queues,
        terminals,
        commands,
        owners,
        members_complete,
    })
}

/// `found` as the remove dialog shows it, with its agents and terminals,
/// its merge evidence and the token to remove it by: none while it has
/// merge conflicts. `caller` is who asks for it, if a command.
///
/// Its ignored paths leave out those `worktree.cleanup.disposable` names,
/// so no client asks over them or lists them as lost. The token has them
/// all, to tell what appears later.
pub(crate) fn inspection(
    shared: &Shared,
    project: &ProjectId,
    mut found: Inspection,
    except: Option<chasm_model::ActionId>,
    caller: Option<Caller>,
) -> Result<WorktreeInspection, String> {
    let merge = merge_evidence(shared, project, &found);
    let Chasm {
        agents,
        queues,
        terminals,
        mut commands,
        owners,
        members_complete,
    } = chasm_in(shared, &found.path, caller)?;
    let others: Vec<_> = (found.processes.iter())
        .filter(|p| !owners.contains_key(&p.pid))
        .cloned()
        .collect();
    let token = found.token.clone().map(|mut git| {
        git.processes = others.iter().map(|p| (p.pid, p.start_us)).collect();
        RemoveToken {
            git,
            agents: agents
                .iter()
                .zip(queues)
                .map(|(a, queued)| ShownAgent {
                    session: a.session,
                    busy: busy(a.state),
                    tasks: a.tasks.clone(),
                    queued,
                })
                .collect(),
            terminals: terminals
                .iter()
                .map(|t| (t.terminal, commands.remove(&t.terminal).unwrap_or_default()))
                .collect(),
            caller,
        }
        .encode()
    });
    let processes = processes(shared, &others);
    let committed = (found.head.as_ref()).and_then(|_| {
        chasm_worktree::inspect::head_committed_ms(
            &crate::worktree::tools(shared).ok()?,
            &found.path,
        )
    });
    let last_activity_ms = crate::cleanup::activity(shared, &found.path, committed);
    let set_aside =
        crate::worktree::files_set_aside(shared, &crate::worktree::tools(shared)?, &found.path)?;
    let facts = crate::cleanup::Facts {
        head: found.head.is_some(),
        locked: found.locked.as_deref().filter(|_| !found.unlocks()),
        changed: found.changed.len(),
        untracked: found.untracked.len(),
        conflicted: found.conflicted.len(),
        set_aside: set_aside.len(),
        ignored: &found.ignored,
        // To a removal, what another's snapshot keeps isn't lost.
        unpushed_count: match except {
            Some(_) => found.unpushed_count - found.snapshotted,
            None => found.unpushed_count,
        },
        merge: merge.as_ref(),
        agents: &agents,
        terminals: &terminals,
        processes: Some((processes.len(), found.processes_complete)),
        members_complete,
        operation: crate::cleanup::operation(shared, &found.path, except),
        last_activity_ms,
    };
    let config = shared.settings.config();
    let disposable = &config.worktree.cleanup_disposable;
    let holds = crate::cleanup::holds(&facts, disposable, now_ms());
    found
        .ignored
        .retain(|p| !crate::cleanup::is_disposable(p, disposable));
    Ok(WorktreeInspection {
        path: found.path.to_string_lossy().into_owned(),
        branch: found.branch,
        head: found.head,
        main: found.main,
        locked: found.locked,
        interrupted: found.interrupted,
        changed: found.changed,
        untracked: found.untracked,
        ignored: found.ignored,
        conflicted: found.conflicted,
        submodules: found.submodules,
        nested: found.nested,
        set_aside,
        unpushed: found
            .unpushed
            .into_iter()
            .map(|c| UnpushedCommit {
                oid: c.oid,
                subject: c.subject,
            })
            .collect(),
        unpushed_count: found.unpushed_count,
        merge,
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
        processes,
        processes_incomplete: !found.processes_complete,
        token,
        holds,
        last_activity_ms,
    })
}

/// `others` as the dialog lists them: a process tree is one row, as an
/// agent's tool servers go with it, but never below a process that is
/// [`kept`], so a tmux pane's shell gets its own row.
fn processes(shared: &Shared, others: &[chasm_worktree::procs::Process]) -> Vec<WorktreeProcess> {
    let kept: HashMap<i32, bool> = others
        .iter()
        .map(|p| (p.pid, kept(shared, p.pid)))
        .collect();
    let is_kept = |pid| kept.get(&pid).copied().unwrap_or(false);
    let parent = |pid| match is_kept(pid) {
        true => None,
        false => chasm_worktree::procs::parent(pid).filter(|up| !is_kept(*up)),
    };
    let mut panes = TmuxPanes::default();
    chasm_worktree::procs::trees(others, parent)
        .into_iter()
        .map(|(p, children)| {
            let name = match tmux(p.pid) {
                Some(server) => match server {
                    true => "tmux server".to_owned(),
                    false => "tmux".to_owned(),
                },
                None => panes
                    .window(p.pid)
                    .map_or_else(|| p.name.clone(), |w| format!("tmux window {w}")),
            };
            WorktreeProcess {
                pid: p.pid,
                start_us: p.start_us,
                name,
                cwd: p.cwd.to_string_lossy().into_owned(),
                children: children as u32,
                kept: is_kept(p.pid),
            }
        })
        .collect()
}

/// Whether process `pid` isn't to be stopped from the dialog: it is this
/// channel's, or tmux, whose server holds sessions that work elsewhere.
pub(crate) fn kept(shared: &Shared, pid: i32) -> bool {
    is_tmux(pid) || procs::of_channel(&shared.paths, pid)
}

/// Whether process `pid` runs tmux, whose server holds sessions that work
/// elsewhere.
pub(crate) fn is_tmux(pid: i32) -> bool {
    tmux(pid).is_some()
}

/// Whether process `pid` runs tmux, and if so whether it is the server.
fn tmux(pid: i32) -> Option<bool> {
    procs::exe_path(pid)
        .filter(|exe| exe.file_name() == Some("tmux".as_ref()))
        .map(|_| {
            sample::proc(pid).is_some_and(|p| {
                // A Linux subreaper can adopt a detached tmux server.
                #[cfg(target_os = "linux")]
                {
                    match p.name.as_str() {
                        "tmux: server" => true,
                        "tmux: client" => false,
                        _ => p.ppid == 1,
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    p.ppid == 1
                }
            })
        })
}

/// How long a tmux server gets to list its panes.
#[cfg(unix)]
const TMUX_WAIT: Duration = Duration::from_secs(1);

/// The windows of the panes of tmux servers, asked once per server.
#[derive(Default)]
struct TmuxPanes {
    /// By server pid: its panes' shells' pids and their windows' names.
    #[cfg(unix)]
    servers: HashMap<i32, Vec<(i32, String)>>,
}

impl TmuxPanes {
    /// The name of the window whose pane process `pid` is the shell of,
    /// if a tmux server of this user started it.
    #[cfg(windows)]
    fn window(&mut self, _: i32) -> Option<String> {
        None
    }
    #[cfg(unix)]
    fn window(&mut self, pid: i32) -> Option<String> {
        // SAFETY: no preconditions.
        let uid = unsafe { libc::geteuid() };
        let tmpdir = std::env::var_os("TMUX_TMPDIR")
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "/tmp".into());
        self.window_in(pid, &[Path::new(&tmpdir).join(format!("tmux-{uid}"))])
    }

    /// [`Self::window`], with the server's socket named by the pane's
    /// environment or else found in `dirs`: macOS withholds the
    /// environment of its own shells.
    #[cfg(unix)]
    fn window_in(&mut self, pid: i32, dirs: &[PathBuf]) -> Option<String> {
        // SAFETY: no preconditions.
        let uid = unsafe { libc::geteuid() };
        let server = sample::proc(pid)?.ppid;
        if tmux(server) != Some(true) || sample::proc(server)?.uid != uid {
            return None;
        }
        let panes = self.servers.entry(server).or_insert_with(|| {
            // TMUX is `socket,server pid,session`.
            let named = procs::env_var(pid, "TMUX")
                .and_then(|v| v.split(',').next().map(PathBuf::from))
                .into_iter();
            let found = dirs
                .iter()
                .flat_map(std::fs::read_dir)
                .flatten()
                .flatten()
                .map(|e| e.path());
            named
                .chain(found)
                .find_map(|socket| tmux_panes(server, &socket))
                .unwrap_or_default()
        });
        panes
            .iter()
            .find(|(pane, _)| *pane == pid)
            .map(|(_, window)| window.clone())
            .filter(|w| !w.is_empty())
    }
}

/// The panes of the tmux server `server` listening on `socket`, by their
/// shells' pids, with their windows' names; `None` if another server or
/// none answers there within [`TMUX_WAIT`].
#[cfg(unix)]
fn tmux_panes(server: i32, socket: &Path) -> Option<Vec<(i32, String)>> {
    use std::io::Read as _;
    let mut cmd = std::process::Command::new(procs::exe_path(server)?);
    cmd.env_remove("TMUX")
        .arg("-S")
        .arg(socket)
        .args([
            "list-panes",
            "-a",
            "-F",
            "#{pid} #{pane_pid} #{window_name}",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = chasm_core::spawn::spawn(&mut cmd).ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut out = String::new();
        stdout.read_to_string(&mut out).map(|_| out)
    });
    let deadline = Instant::now() + TMUX_WAIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().ok()?.ok()?;
    if !status?.success() {
        return None;
    }
    let mut panes = Vec::new();
    for line in out.lines() {
        let mut fields = line.splitn(3, ' ');
        if fields.next()? != server.to_string() {
            return None;
        }
        let pane = fields.next()?.parse().ok()?;
        panes.push((pane, fields.next().unwrap_or_default().to_owned()));
    }
    Some(panes)
}

/// Answers `StopProcesses`, on its own thread, as stopping waits up to
/// [`procs::STOP_GRACE`] and the connection's other actions shouldn't.
pub(crate) fn stop_processes(
    shared: &Arc<Shared>,
    conn: &Arc<crate::publish::out::Conn>,
    action_id: chasm_model::ActionId,
    action: &Action,
) {
    crate::command::act_detached(shared, conn, action_id, action, |shared, _, action| {
        stop(shared, action).map(|()| None)
    });
}

/// Stops what `StopProcesses` names, as it says.
fn stop(shared: &Shared, action: &Action) -> Result<(), chasm_protocol::Rejection> {
    use chasm_protocol::Rejection;
    let Action::StopProcesses {
        worktree,
        processes,
    } = action
    else {
        unreachable!("only StopProcesses comes here");
    };
    let internal = |message: String| Rejection::Internal { message };
    let catalog = crate::worktree::catalog_of(shared, &worktree.project, None)
        .map_err(internal)?
        .ok_or(Rejection::NotFound {})?;
    let dir = chasm_core::os::canonicalize(&worktree.path).map_err(|_| Rejection::NotFound {})?;
    if !catalog.worktrees.iter().any(|w| w.path == dir) {
        return Err(Rejection::NotFound {});
    }
    // Only what an inspection would list: working inside it, not chasm's.
    let (inside, _complete) = chasm_worktree::procs::working_in(&dir);
    #[cfg(windows)]
    if !_complete && inside.is_empty() && !processes.is_empty() {
        return Err(Rejection::Unsupported {});
    }
    let mut roots = Vec::new();
    for target in processes {
        if !inside
            .iter()
            .any(|p| p.pid == target.pid && p.start_us == target.start_us)
        {
            continue;
        }
        if kept(shared, target.pid) {
            return Err(Rejection::Unsupported {});
        }
        let pane = TmuxPanes::default().window(target.pid).is_some();
        roots.push(procs::Stop {
            pid: target.pid,
            start_us: target.start_us,
            ask: if pane {
                chasm_core::os::Signal::Hangup.raw()
            } else {
                chasm_core::os::Signal::Terminate.raw()
            },
        });
    }
    let spare = |p: &sample::Proc| kept(shared, p.pid);
    let (_, left) = procs::stop_trees(&roots, spare, procs::STOP_GRACE)
        .map_err(|e| internal(format!("cannot list processes: {e}")))?;
    all_gone(&left)
}

/// Refuses while processes `left` run on after [`procs::stop_trees`].
pub(crate) fn all_gone(left: &[i32]) -> Result<(), chasm_protocol::Rejection> {
    if left.is_empty() {
        return Ok(());
    }
    let left: Vec<_> = left.iter().map(i32::to_string).collect();
    let message = format!("still running after SIGKILL: {}", left.join(", "));
    Err(chasm_protocol::Rejection::Internal { message })
}

fn busy(state: WorktreeAgentState) -> bool {
    !matches!(state, WorktreeAgentState::Idle {})
}

/// What changed in `now` since `shown`, before anything is stopped: a
/// hard hold if `policy` is cleanup's, a new agent, task, terminal or
/// command, an agent that got busy, a new process that isn't theirs, or
/// processes that aren't theirs unless `policy` allows them. With nothing
/// of chasm's at work there, files are compared too, as nothing that is
/// stopped could still be writing them. An error if git would refuse to
/// remove it, so nothing is stopped for a removal that can't happen.
pub(crate) fn changes_before_stop(
    shown: &RemoveToken,
    now: &WorktreeInspection,
    policy: crate::worktree::Policy,
) -> Result<Vec<String>, String> {
    use crate::worktree::Policy;
    let allow_processes = matches!(
        policy,
        Policy::Manual {
            allow_processes: true
        }
    );
    if let Some(reason) = now.locked.as_ref().filter(|_| !now.unlocks()) {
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
    let Some(now_token) = &now.token else {
        return Ok(chasm_worktree::remove::unkept(&now.submodules, &now.nested));
    };
    let now_token = RemoveToken::decode(now_token)?;
    let mut changes = Vec::new();
    if policy == (Policy::Cleanup {}) {
        changes.extend(now.holds.iter().filter(|h| h.is_hard()).map(Hold::label));
    }
    let at_work = now_token
        .agents
        .iter()
        .any(|a| a.busy || !a.tasks.is_empty())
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
    for agent in &now_token.agents {
        match shown.agents.iter().find(|s| s.session == agent.session) {
            None => changes.push("an agent started in it".to_owned()),
            Some(was) => {
                if agent.busy && !was.busy {
                    changes.push("an agent got busy".to_owned());
                }
                if agent.tasks.iter().any(|t| !was.tasks.contains(t)) {
                    changes.push("an agent started a task".to_owned());
                }
                // Archiving it would drop the prompt.
                if agent.queued.iter().any(|q| !was.queued.contains(q)) {
                    changes.push("a prompt was queued for an agent".to_owned());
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
            changes.push(chasm_worktree::remove::process_started(process.0));
        }
    }
    if changes.is_empty() && !allow_processes && !now.processes.is_empty() {
        changes.push(chasm_worktree::remove::OTHERS_RUN.to_owned());
    }
    Ok(changes)
}

/// What [`archive_and_close`] found.
pub(crate) struct Settled {
    /// Something of chasm's ran there, or may have.
    pub ran: bool,
}

/// Archives the worktree's agents, mid-turn or not, and closes its
/// terminals, in one transaction by the removal `op`; then waits until
/// their runs have ended and nothing is left of them, or `stop` is set. The
/// chat of an automation's run stays: a run not over ends as stopped,
/// nothing wakes its agent any more, and what is queued for it is set aside,
/// or with `replies` still goes.
pub(crate) fn archive_and_close(
    shared: &Arc<Shared>,
    op: chasm_model::ActionId,
    path: &Path,
    replies: bool,
    stop: &AtomicBool,
    on_line: &mut dyn FnMut(&str),
) -> Result<Settled, StepError> {
    let sql = |e: rusqlite::Error| StepError::failed(e.to_string());
    if stop.load(Ordering::Relaxed) {
        return Err(stopped("stopped before anything was archived"));
    }
    // One that is over ends with what its agent said.
    let underway = crate::automation::over::underway(shared).map_err(sql)?;
    let now = now_ms();
    let mut effects = Vec::new();
    let mut stops = Vec::new();
    let mut discarded = Vec::new();
    let mut withdrawn = Vec::new();
    let mut kept = Vec::new();
    let (archived, closed, inv) = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let inv = inventory(&tx, path).map_err(sql)?;
        let mut archived = Vec::new();
        for agent in inv.agents.iter().filter(|a| !a.archived) {
            match agent.role {
                SessionRole::Ordinary {} | SessionRole::SideChat { .. } => {}
                // Its chat outlives the worktree; its agent stops and a pane
                // showing it goes.
                SessionRole::AutomationRun {} => {
                    layout::unbind_agent(&tx, agent.session).map_err(sql)?;
                    if !replies && underway.contains(&agent.session) {
                        crate::automation::over::removed(&tx, agent.session, now).map_err(sql)?;
                    }
                    let id = agent.session.to_string();
                    crate::automation::tree::end_wakes(&tx, &id, now).map_err(sql)?;
                    if !replies {
                        crate::command::stash_queued(&tx, &id, now).map_err(sql)?;
                    }
                    kept.push(agent.session);
                    continue;
                }
            }
            // An untouched blank tab goes, as archiving it would make it.
            if crate::discard::discard(&tx, agent.session).map_err(sql)? {
                layout::unbind_agent(&tx, agent.session).map_err(sql)?;
                discarded.push(agent.session);
                continue;
            }
            let id = agent.session.to_string();
            disposition::archive(&tx, &id, op, now).map_err(sql)?;
            withdrawn.extend(crate::worktree::withdraw(&tx, &id).map_err(sql)?);
            layout::unbind_agent(&tx, agent.session).map_err(sql)?;
            archived.push(agent.session);
        }
        // An archived agent's run, this removal's or an earlier archive's,
        // is stopped; one that ended takes no restart.
        for agent in &inv.agents {
            let id = agent.session.to_string();
            match &agent.run {
                Some(run) => match if replies && kept.contains(&agent.session) {
                    stop::request_idle(&tx, &id, run, now)
                } else {
                    stop::request(&tx, &id, run, now)
                }
                .map_err(StepError::failed)?
                {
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
        (archived, closed, inv)
    };
    // What runs of theirs, by identity: a process the runs' own cleanup
    // can't tell is theirs (a platform binary hides its environment) is
    // killed once they have ended.
    let doomed: Vec<(i32, u64)> = owners(shared, &inv)
        .into_keys()
        .filter_map(|pid| sample::proc(pid).map(|p| (pid, p.start_us)))
        .collect();
    if !archived.is_empty() || !closed.is_empty() {
        on_line(&format!(
            "archiving {} agent{}, closing {} terminal{}",
            archived.len(),
            if archived.len() == 1 { "" } else { "s" },
            closed.len(),
            if closed.len() == 1 { "" } else { "s" },
        ));
    }
    // Archiving ended their watches: a check running stops at the next look.
    if !archived.is_empty() || !kept.is_empty() {
        shared.wake_schedule();
    }
    if !kept.is_empty() {
        crate::automation::changed(shared);
    }
    for session in &kept {
        shared.engine().control_changed(&session.to_string());
    }
    crate::discard::forget(shared, &discarded, false);
    crate::worktree::withdrawn(shared, &withdrawn);
    for session in &archived {
        shared.publish(GlobalMsg::Disposition(*session));
        // Archiving ended its heartbeats.
        shared.engine().control_changed(&session.to_string());
        shared.engine().look(&session.to_string());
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
    if !archived.is_empty() || !closed.is_empty() || !discarded.is_empty() || !kept.is_empty() {
        shared.publish(GlobalMsg::Workspace);
    }
    drain(shared, &inv, &doomed, stop)?;
    let ran = !inv.terminals.is_empty()
        || inv.agents.iter().any(|a| a.run.is_some())
        || !doomed.is_empty();
    Ok(Settled { ran })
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
            // A stop's worker signals its run on its own deadline, a crash
            // cleanup's too, though `pending` hides that until it fails:
            // killing here would cut its SIGTERM grace short.
            let stopping = shared
                .with_db(|db| {
                    Ok::<_, rusqlite::Error>(
                        stop::pending(db, &id)?.is_some()
                            || match &agent.last_run {
                                Some(run) => stop::unfinished(db, &id, run)?,
                                None => false,
                            },
                    )
                })
                .map_err(|e| failed(e.to_string()))?;
            if stopping {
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
                if sample::proc(pid).is_some_and(|p| !p.zombie && p.start_us == start_us) {
                    // SAFETY: a process of this user, by pid and start time.
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(pid, chasm_core::os::Signal::Kill.raw())
                    };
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_a_prompts_helpers_are_named_as_one() {
        assert!(prompt_helper("gitstatusd"));
        assert!(prompt_helper("gitstatusd-darwin-arm64"));
        for other in ["gitstatus", "gitstatusd2", "sleep", "node", "zsh"] {
            assert!(!prompt_helper(other), "{other}");
        }
    }

    #[test]
    fn the_asking_command_is_itself_and_its_ancestors_in_its_terminal_or_agent() {
        let id = || TerminalId(ulid::Ulid::generate());
        let (mine, other) = (id(), id());
        let agent = SessionId(ulid::Ulid::generate());
        // Shell 10 runs make 11, which runs chasm 12 and sleep 13; 20 is
        // another terminal's, 1 no one's. Agent 30 runs chasm 31.
        let owners = HashMap::from([
            (10, Owner::Terminal(mine, true)),
            (11, Owner::Terminal(mine, false)),
            (12, Owner::Terminal(mine, false)),
            (13, Owner::Terminal(mine, false)),
            (20, Owner::Terminal(other, false)),
            (30, Owner::Agent(agent)),
            (31, Owner::Agent(agent)),
        ]);
        let read = |pid| {
            let parent = match pid {
                12 | 13 => 11,
                11 => 10,
                31 => 30,
                _ => 1,
            };
            Some((parent, 7))
        };
        let asking = |caller| asking_in(caller, &owners, read);
        assert_eq!(asking(Some((12, 7))), HashSet::from([10, 11, 12]));
        assert_eq!(asking(Some((12, 8))), HashSet::new(), "a reused pid");
        assert_eq!(asking(Some((31, 7))), HashSet::from([30, 31]));
        assert_eq!(asking(Some((99, 7))), HashSet::new(), "outside chasm");
        assert_eq!(asking(None), HashSet::new());
    }

    #[test]
    fn a_tmux_panes_shell_is_named_by_its_window() {
        let Ok(exe) = which_tmux() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let sockets = dir.path().join("sockets");
        std::fs::create_dir(&sockets).unwrap();
        let socket = sockets.join("private");
        let run = |args: &[&str]| {
            std::process::Command::new(&exe)
                .env_remove("TMUX")
                .env_remove("TMUX_PANE")
                .arg("-S")
                .arg(&socket)
                .args(["-f", "/dev/null"])
                .args(args)
                .output()
                .unwrap()
        };
        let made = run(&[
            "new-session",
            "-d",
            "-s",
            "t",
            "-n",
            "builds",
            "/bin/sh -c 'sleep 60'",
        ]);
        assert!(made.status.success(), "{made:?}");
        // The server goes with the test, passed or not.
        struct Server<F: Fn(&[&str]) -> std::process::Output>(F);
        impl<F: Fn(&[&str]) -> std::process::Output> Drop for Server<F> {
            fn drop(&mut self) {
                (self.0)(&["kill-server"]);
            }
        }
        let server_guard = Server(run);
        let run = &server_guard.0;
        let field = |format: &str| -> i32 {
            let out = run(&["display-message", "-p", "-t", "t", format]);
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse()
                .unwrap_or(0)
        };
        let (pane, server) = (field("#{pane_pid}"), field("#{pid}"));
        // Until the pane's process runs its command it is tmux's, whose
        // environment names the socket; macOS withholds the shell's.
        // The command's `sh` and `sleep` are in /bin, which may be a link
        // (as to /usr/bin, where tmux may be too).
        let tmux_exe = chasm_core::os::canonicalize(&exe).unwrap();
        let bin = chasm_core::os::canonicalize("/bin").unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !procs::exe_path(pane)
            .is_some_and(|running| running.starts_with(&bin) && running != tmux_exe)
        {
            assert!(Instant::now() < deadline, "the pane's command never ran");
            thread::sleep(Duration::from_millis(10));
        }
        let named = TmuxPanes::default().window_in(pane, std::slice::from_ref(&sockets));
        let elsewhere = TmuxPanes::default().window_in(pane, &[dir.path().join("none")]);
        let (as_server, as_pane) = (tmux(server), tmux(pane));
        drop(server_guard);
        assert_eq!(named.as_deref(), Some("builds"));
        // Only the pane's environment can name the socket then, and macOS
        // withholds it.
        let named_by_env = cfg!(not(target_os = "macos")).then(|| "builds".to_owned());
        assert_eq!(elsewhere, named_by_env, "no socket of its server to ask");
        assert_eq!((as_server, as_pane), (Some(true), None));
        let me = std::process::id() as i32;
        assert_eq!(TmuxPanes::default().window_in(me, &[sockets]), None);
    }

    fn which_tmux() -> Result<PathBuf, ()> {
        [
            "/opt/homebrew/bin/tmux",
            "/usr/local/bin/tmux",
            "/usr/bin/tmux",
        ]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .ok_or(())
    }

    #[test]
    fn a_reopen_through_a_link_into_a_worktree_being_removed_starts_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = chasm_core::os::canonicalize(dir.path()).unwrap();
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
