//! Actions: the commands clients send with `Act`.
//!
//! Each connection's actions run in order on a worker thread of their own
//! ([`Worker`]). An action is decided in one immediate transaction on
//! chasmd's database: the receipt is looked up first, so retrying an action
//! ID returns its stored result and reusing one with another payload is
//! rejected; then its preconditions are checked and its rows written, and
//! its result is stored as its receipt. A rejection stores nothing else:
//! what deciding it wrote is rolled back. Only `NotReady` and internal
//! failures are left unstored, so they can be retried.
//!
//! Preconditions on evidence (open requests, the current turn, running
//! tasks) are read from the session's actor before the transaction, which
//! holds the database and state locks no actor waits on. A write to a run
//! is committed only while that run is attached and its end unrecorded,
//! checked under both locks, so no write is committed for a run whose end
//! was already reconciled.
//!
//! The `Ack` goes out from the actor that owns what the action changed: the
//! session actor republishes `Live` and the session's index facts, then has
//! the global actor queue the `Ack` behind them; a new session's row is
//! published by the global actor before its `Ack`. A client sees an
//! action's effect no later than its result, and a connection's results in
//! the order it sent the actions, except a worktree operation's: it runs on
//! a thread of its own ([`crate::worktree`]) and is answered when its steps
//! end.
//!
//! Prompts aren't written by `Send`: they are durable `prompts` rows that
//! the [`scheduler`](crate::scheduler) moves to the outbox. Terminal
//! actions are decided by [`crate::terminal`], layout actions by
//! [`crate::layout`]: the runs one reserves are started, and the runs of
//! the terminals one closes ended, after its commit, before its `Ack`.
//!
//! Snooze and settle actions change the session's [`crate::disposition`];
//! the global actor reads it again, with the session's stop, when their
//! `Ack` reaches it, behind the facts the session actor sends first.
//!
//! `Settle` is decided on the session actor's view of the session and the
//! prompts stored: it is refused while a turn runs, a request is open, a
//! prompt is queued, one is on its way to the run or written and its turn
//! not started, or a resume of the session is under way. In its transaction the session is settled, its pane
//! removed ([`crate::layout::unbind_agent`]) and a stop of its current run
//! recorded ([`crate::stop`]), which the worker acts on after the commit.
//! A settled session takes no prompt, snooze or pane, and no run of it
//! starts, until a `Restore` or `UndoSettle`, which wait for the stop to
//! complete and change nothing but its disposition. No session takes a
//! prompt while a run of it is being stopped.

use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::thread;

use chasm_claude_rpc::protocol::Content;
use chasm_model::{
    ActionId, AgentMode, Attachment, Harness, LiveState, PromptSource, Request, RequestId,
    RunState, SessionId, TaskStatus, TerminalId, TurnId, TurnState,
};
use chasm_protocol::layout::{LayoutAction, Placed};
use chasm_protocol::{
    ActResult, Action, AttentionRank, BusyReason, Created, Draft, DraftRev, ProjectId, QueuePlace,
    QueuedPrompt, Rejection, SendMode, ServerMsg, SnoozeUntil, StashedDraft, WorktreeRef,
};
use chasm_shim_protocol::MAX_WRITE;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::attach;
use crate::ctl::RunState as RunPhase;
use crate::harness::{HarnessDriver, Reply};
use crate::outbox::{self, EnqueueError, IntentId};
use crate::profile::Profile;
use crate::publish::SessionFacts;
use crate::publish::global::{Ack, GlobalMsg};
use crate::publish::out::Conn;
use crate::{Shared, State, disposition, now_ms, seal, stop, terminal};

/// The longest name [`Action::RenameSession`] keeps, in characters.
const RENAMED_MAX: usize = 200;

/// A session's durable state beside its evidence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Control {
    pub draft: Option<Draft>,
    /// Prompts not yet written, in the order they go out.
    pub queued: Vec<QueuedPrompt>,
    /// Drafts set aside, newest first.
    pub stash: Vec<StashedDraft>,
    /// The latest turn the user has seen.
    pub seen: Option<TurnId>,
    /// The runs the user asked to stop ([`crate::stop`]).
    pub stopped: Vec<chasm_model::RunSeq>,
    /// Why the last resume from the current run was blocked, while no
    /// resume from it has started since.
    pub resume_blocked: Option<String>,
    /// The session's heartbeats ([`crate::schedule::recent`]).
    pub heartbeats: Vec<chasm_protocol::Heartbeat>,
    /// The ended runs queued prompts ask to resume from.
    pub resuming: Vec<chasm_model::RunSeq>,
    /// What chasm calls the session besides its agent ([`Titles`]).
    pub titles: Titles,
}

/// The session's names chasm keeps (`sessions.renamed`,
/// `generated_title` and `title_claimed`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Titles {
    /// The name the user gave it, over every other.
    pub renamed: Option<String>,
    /// The title chasm generated for it ([`crate::titles`]).
    pub generated: Option<String>,
    /// A generation was started for it.
    pub claimed: bool,
}

/// The title a session shows: the user's name for it, else its agent's
/// (`agent`), else the one chasm generated, else its first prompt read as
/// a title (`first`). One with no text but whitespace counts as none.
pub fn title_over(
    renamed: Option<&str>,
    agent: Option<&str>,
    generated: Option<&str>,
    first: Option<&str>,
) -> Option<String> {
    [renamed, agent, generated, first]
        .into_iter()
        .flatten()
        .find(|t| !t.trim().is_empty())
        .map(str::to_owned)
}

impl Titles {
    /// The title shown over `live`'s own (see [`title_over`]).
    pub fn over(&self, live: &LiveState) -> Option<String> {
        title_over(
            self.renamed.as_deref(),
            live.title.as_deref(),
            self.generated.as_deref(),
            live.first_prompt.as_deref(),
        )
    }
}

/// The title `session`, whose live state is `live`, shows; its own, if
/// its stored titles can't be read.
pub(crate) fn shown_title(db: &Connection, session: &str, live: &LiveState) -> Option<String> {
    titles(db, session)
        .inspect_err(|e| eprintln!("chasmd: cannot read session {session}'s titles: {e}"))
        .unwrap_or_default()
        .over(live)
}

/// The session's [`Titles`]; the default for a session without a row.
pub fn titles(db: &Connection, session: &str) -> rusqlite::Result<Titles> {
    db.query_row(
        "SELECT renamed, generated_title, title_claimed FROM sessions WHERE session_id = ?1",
        [session],
        |r| {
            Ok(Titles {
                renamed: r.get(0)?,
                generated: r.get(1)?,
                claimed: r.get(2)?,
            })
        },
    )
    .optional()
    .map(Option::unwrap_or_default)
}

impl Control {
    pub fn draft(&self) -> Draft {
        self.draft.clone().unwrap_or(empty_draft())
    }
}

pub fn control(db: &Connection, session: &str) -> rusqlite::Result<Control> {
    let draft = draft(db, session)?;
    let mut stmt = db.prepare_cached(
        "SELECT action_id, text, mode, queued_at, attachments FROM prompts \
         WHERE session_id = ?1 AND status = 'queued' ORDER BY seq",
    )?;
    let queued = stmt
        .query_map([session], |r| {
            let action: String = r.get(0)?;
            let mode: String = r.get(2)?;
            let attachments: String = r.get(4)?;
            Ok((action, r.get(1)?, mode, r.get(3)?, attachments))
        })?
        .filter_map(|row| {
            let (action, text, mode, queued_ms, attachments) = match row {
                Ok(row) => row,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(QueuedPrompt {
                action: action.parse().ok()?,
                text,
                attachments: attach::from_json(&attachments),
                mode: parse_mode(&mode),
                queued_ms,
            }))
        })
        .collect::<rusqlite::Result<_>>()?;
    Ok(Control {
        draft,
        queued,
        stash: stash(db, session)?,
        seen: seen(db, session)?,
        stopped: crate::stop::stopped_runs(db, session)?,
        resume_blocked: resume_blocked(db, session)?,
        heartbeats: crate::schedule::recent(db, session)?,
        resuming: resuming(db, session)?,
        titles: titles(db, session)?,
    })
}

/// The latest turn the user has seen of the session, if any.
pub fn seen(db: &Connection, session: &str) -> rusqlite::Result<Option<TurnId>> {
    db.query_row(
        "SELECT run, turn FROM seen_marks WHERE session_id = ?1",
        [session],
        |r| {
            Ok(TurnId {
                run: chasm_model::RunSeq(r.get(0)?),
                n: r.get(1)?,
            })
        },
    )
    .optional()
}

/// The actions that queued the session's queued prompts.
pub fn queued_actions(db: &Connection, session: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.prepare_cached(
        "SELECT action_id FROM prompts WHERE session_id = ?1 AND status = 'queued' ORDER BY seq",
    )?;
    stmt.query_map([session], |r| r.get(0))?.collect()
}

fn resuming(db: &Connection, session: &str) -> rusqlite::Result<Vec<chasm_model::RunSeq>> {
    let mut stmt = db.prepare_cached(
        "SELECT DISTINCT resume_from FROM prompts WHERE session_id = ?1 AND status = 'queued' \
         AND resume_from IS NOT NULL",
    )?;
    stmt.query_map([session], |r| r.get::<_, String>(0))?
        .filter_map(|run| run.map(|run| crate::source::parse_run(&run)).transpose())
        .collect()
}

/// The detail of the session's last resume attempt from its current run,
/// if that attempt was blocked: a resume that starts moves the current run
/// on.
fn resume_blocked(db: &Connection, session: &str) -> rusqlite::Result<Option<String>> {
    let last: Option<(Option<String>, String)> = db
        .prepare_cached(
            "SELECT a.new_run, a.detail FROM resume_attempts a JOIN sessions s \
             ON s.session_id = a.session_id AND s.current_run = a.from_run \
             WHERE a.session_id = ?1 ORDER BY a.attempt_id DESC LIMIT 1",
        )?
        .query_row([session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(last.and_then(|(new_run, detail)| new_run.is_none().then_some(detail)))
}

pub(crate) fn draft(db: &Connection, session: &str) -> rusqlite::Result<Option<Draft>> {
    db.query_row(
        "SELECT rev, text, attachments FROM drafts WHERE session_id = ?1",
        [session],
        |r| {
            Ok(Draft {
                rev: DraftRev(r.get::<_, i64>(0)? as u64),
                text: r.get(1)?,
                attachments: attach::from_json(&r.get::<_, String>(2)?),
            })
        },
    )
    .optional()
}

fn empty_draft() -> Draft {
    Draft {
        rev: DraftRev(0),
        text: String::new(),
        attachments: Vec::new(),
    }
}

fn parse_mode(mode: &str) -> SendMode {
    match mode {
        "steer" => SendMode::Steer,
        _ => SendMode::Queue,
    }
}

fn mode_str(mode: SendMode) -> &'static str {
    match mode {
        SendMode::Queue => "queue",
        SendMode::Steer => "steer",
    }
}

/// A turn as a prompt's `wait_turn` records it.
pub fn turn_key(turn: Option<TurnId>) -> String {
    turn.map_or_else(String::new, |t| format!("{}.{}", t.run, t.n))
}

/// The session an action targets, if any.
fn target(action: &Action) -> Option<SessionId> {
    match action {
        Action::Send { session, .. }
        | Action::AddHeartbeat { session, .. }
        | Action::RemoveHeartbeat { session, .. }
        | Action::Approve { session, .. }
        | Action::ApproveAlways { session, .. }
        | Action::Deny { session, .. }
        | Action::Answer { session, .. }
        | Action::Interrupt { session, .. }
        | Action::StopTask { session, .. }
        | Action::SetDraft { session, .. }
        | Action::StashDraft { session, .. }
        | Action::RestoreStashed { session, .. }
        | Action::DropStashed { session, .. }
        | Action::MarkSeen { session, .. }
        | Action::MarkUnread { session }
        | Action::Resend { session, .. }
        | Action::Discard { session, .. }
        | Action::EditQueued { session, .. }
        | Action::SendQueuedNow { session, .. }
        | Action::RemoveQueued { session, .. }
        | Action::MoveQueued { session, .. }
        | Action::Snooze { session, .. }
        | Action::Wake { session }
        | Action::UndoSnooze { session, .. }
        | Action::Settle { session }
        | Action::StopAgent { session, .. }
        | Action::UndoSettle { session, .. }
        | Action::Restore { session }
        | Action::RenameSession { session, .. }
        | Action::SetHarness { session, .. }
        | Action::SetApprovals { session, .. }
        | Action::SetModel { session, .. }
        | Action::SetMode { session, .. }
        | Action::SetEffort { session, .. }
        | Action::Rewind { session, .. }
        | Action::UndoRewind { session, .. }
        | Action::AskAside { session, .. }
        | Action::CloseAside { session }
        | Action::UndoAside { session } => Some(*session),
        Action::NewSession { .. }
        | Action::ForkSession { .. }
        | Action::HandOver { .. }
        | Action::CreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. }
        | Action::UnlockWorktree { .. }
        | Action::OpenProject { .. }
        | Action::DismissRunaway { .. }
        | Action::StopProcesses { .. }
        | Action::StopJob { .. }
        | Action::SetUiState { .. }
        | Action::CreateShell { .. }
        | Action::EnsurePopup { .. }
        | Action::RunPopup { .. }
        | Action::CloseTerminal { .. }
        | Action::ReopenTerminal { .. }
        | Action::DiscardUntouched {}
        | Action::DeleteHistory { .. }
        | Action::SetDefaultMode { .. }
        | Action::Layout(_) => None,
    }
}

/// Whether deciding the action reads the session's live state.
fn needs_live(action: &Action) -> bool {
    !matches!(
        action,
        Action::AddHeartbeat { .. }
            | Action::RemoveHeartbeat { .. }
            | Action::SetDraft { .. }
            | Action::StashDraft { .. }
            | Action::RestoreStashed { .. }
            | Action::DropStashed { .. }
            | Action::Resend { .. }
            | Action::Discard { .. }
            | Action::EditQueued { .. }
            | Action::RemoveQueued { .. }
            | Action::MoveQueued { .. }
            | Action::NewSession { .. }
            | Action::ForkSession { .. }
            | Action::HandOver { .. }
            | Action::SetHarness { .. }
            | Action::SetApprovals { .. }
            | Action::SetMode { .. }
            | Action::CreateWorktree { .. }
            | Action::RestoreWorktree { .. }
            | Action::RemoveWorktree { .. }
            | Action::RetryWorktreeOp { .. }
            | Action::ContinueWorktreeOp { .. }
            | Action::StopWorktreeOp { .. }
            | Action::DismissWorktreeOp { .. }
            | Action::UnlockWorktree { .. }
            | Action::SetUiState { .. }
            | Action::CreateShell { .. }
            | Action::EnsurePopup { .. }
            | Action::RunPopup { .. }
            | Action::CloseTerminal { .. }
            | Action::ReopenTerminal { .. }
            | Action::Layout(_)
            | Action::DiscardUntouched {}
            | Action::Wake { .. }
            | Action::UndoSnooze { .. }
            | Action::UndoSettle { .. }
            | Action::Restore { .. }
            | Action::RenameSession { .. }
            | Action::UndoRewind { .. }
    )
}

pub(crate) fn hash(action: &Action) -> Vec<u8> {
    let encoded = serde_json::to_vec(action).expect("an action encodes");
    Sha256::digest(&encoded).to_vec()
}

pub(crate) fn rejected(reason: Rejection) -> ActResult {
    ActResult::Rejected { reason }
}

fn done() -> ActResult {
    ActResult::Done {
        created: None,
        draft_rev: None,
    }
}

pub(crate) fn internal(message: impl ToString) -> ActResult {
    rejected(Rejection::Internal {
        message: message.to_string(),
    })
}

/// The stored result of `action_id`, or `PayloadMismatch` if it was stored
/// for another payload. One with no receipt whose ID is older than the
/// receipts chasmd keeps is `Expired`, unstored: it may have been decided.
pub(crate) fn receipt(
    db: &Connection,
    action_id: ActionId,
    hash: &[u8],
) -> rusqlite::Result<Option<ActResult>> {
    let row: Option<(Vec<u8>, String)> = db
        .query_row(
            "SELECT payload_hash, result FROM receipts WHERE action_id = ?1",
            [action_id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if row.is_none() && crate::prune::expired(db, action_id)? {
        return Ok(Some(rejected(Rejection::Expired {})));
    }
    Ok(row.map(|(stored, result)| {
        if stored != hash {
            return rejected(Rejection::PayloadMismatch {});
        }
        serde_json::from_str(&result).unwrap_or_else(|e| internal(format!("bad receipt: {e}")))
    }))
}

/// What deciding an action leaves to do after its commit.
#[derive(Default)]
struct Effects {
    /// A run whose outbox got a row.
    kick: Option<(String, String)>,
    /// A prompt was queued, a model chosen or the approvals mode changed:
    /// the scheduler looks at the session.
    poke: bool,
    /// Terminal runs to start or end.
    terminals: Vec<terminal::Effect>,
    /// A run whose stop was recorded and hasn't completed.
    stop: Option<(String, String)>,
    /// A project's last harness changed.
    projects: bool,
    /// A heartbeat was added or removed: the deadline thread looks again.
    schedule: bool,
    /// A rewind recorded, or begun if its files go back first.
    rewound: Option<(ActionId, bool)>,
    /// A rewind undone.
    undone: Option<crate::rewind::Undone>,
    /// Sessions discarded ([`crate::discard`]).
    discarded: Vec<SessionId>,
}

/// Decides and commits `action`.
fn execute(shared: &Shared, action_id: ActionId, action: &Action) -> (ActResult, Effects) {
    let hash = hash(action);
    // A replay or a refusal leaves the file system alone.
    match receipt(&shared.db(), action_id, &hash) {
        Ok(Some(result)) => return (result, Effects::default()),
        Ok(None) => {}
        Err(e) => return (internal(e), Effects::default()),
    }
    if !shared.state().global_blockers().is_empty() {
        return (rejected(Rejection::NotReady {}), Effects::default());
    }
    // Asks git and touches the file system, so outside the transaction and
    // state lock.
    let prepared = match prepare(shared, action_id, action) {
        Ok(prepared) => prepared,
        Err(e) => return (internal(e), Effects::default()),
    };
    let allocated = prepared.session();
    let put_back = match &prepared.undo {
        Some(Ok(Some(put_back))) => Some(put_back.clone()),
        _ => None,
    };
    let (result, fx) = execute_with(shared, action_id, &hash, action, prepared);
    // Files an undo put back go as they were if it didn't commit.
    if let Some(put_back) = put_back
        && !matches!(result, ActResult::Done { .. })
    {
        crate::rewind::put_back_abandoned(shared, &put_back);
    }
    // A session allocated and not recorded leaves no directory.
    if let Some(session) = allocated {
        let recorded = matches!(
            &result,
            ActResult::Done {
                created: Some(
                    Created::Session { session: s }
                    | Created::Placed {
                        resource: Placed::Agent { session: s },
                        ..
                    }
                ),
                ..
            } if *s == session
        );
        if !recorded {
            let run = chasm_run::run_dir(&shared.paths, &session.to_string(), "1");
            for dir in run.ancestors().skip(1).take(2) {
                let _ = fs::remove_dir(dir);
            }
        }
    }
    (result, fx)
}

/// What an action needs looked up or made before its transaction.
#[derive(Default)]
struct Prepared {
    /// The worktree it names, as git lists it.
    worktree: Option<terminal::Target>,
    /// The worktree of the session a layout action shows, or of a
    /// `NewSession`'s directory.
    owner: Option<WorktreeRef>,
    /// A `NewSession`'s, `ForkSession`'s or `HandOver`'s session.
    allocated: Option<Result<Allocated, Rejection>>,
    /// What a `ForkSession` copies.
    fork: Option<crate::fork::Fork>,
    /// What a `HandOver` carries on.
    handover: Option<crate::handover::HandOver>,
    /// Where a forking `NewSession` forks the session it resumes.
    fork_tip: Option<crate::fork::Past>,
    /// A layout `Place`'s new resource.
    fresh: Option<Result<crate::layout::Fresh, Rejection>>,
    /// Where a `ReopenTerminal` starts its run.
    reopen: Option<terminal::Reopen>,
    /// What an `EnsurePopup` found about the popup's current run.
    popup: Option<terminal::PopupRun>,
    /// A `Settle`'s session is being resumed, as seen under the database
    /// lock: a resume that starts later sees it settled.
    resuming: bool,
    /// What a `Send` gives the agent, its attachments read from the store.
    content: Option<Result<Vec<Content>, Rejection>>,
    /// A `Rewind`'s prompt and files.
    rewind: Option<Result<crate::rewind::Prepared, Rejection>>,
    /// The files an `UndoRewind` put back, if its rewind restored them.
    undo: Option<Result<Option<crate::rewind::PutBack>, Rejection>>,
    /// The modes new sessions start in by harness, for a `NewSession` or
    /// `SetHarness` (`agents.default_mode`).
    default_modes: std::collections::BTreeMap<Harness, AgentMode>,
    /// A `StopAgent`'s writes to the agent as of before its state was
    /// read, and whether chasm continues turns a rate limit failed.
    stop_agent: Option<StopAgentSeen>,
    /// The config in force, for the profiles sessions start in.
    config: std::sync::Arc<chasm_config::Config>,
}

/// What a `StopAgent` saw before its transaction.
#[derive(Clone, Copy, Debug)]
struct StopAgentSeen {
    /// [`crate::idle_stop::writes_mark`]: a write after it is one the
    /// agent's state may not show yet.
    writes_mark: i64,
    /// `agents.auto_continue`.
    continuing: bool,
}

impl Prepared {
    /// The session it allocated a directory for.
    fn session(&self) -> Option<SessionId> {
        match (&self.allocated, &self.fresh) {
            (Some(Ok((session, ..))), _) => Some(*session),
            (_, Some(Ok(fresh))) => fresh.session(),
            _ => None,
        }
    }
}

fn prepare(shared: &Shared, action_id: ActionId, action: &Action) -> Result<Prepared, String> {
    let worktree = match action {
        Action::CreateShell { worktree }
        | Action::EnsurePopup { worktree }
        | Action::RunPopup { worktree, .. } => Some(worktree),
        Action::Layout(layout) => crate::layout::resolves(layout),
        _ => None,
    };
    let worktree = worktree.map(|w| terminal::resolve(shared, w)).transpose()?;
    let mut prepared = Prepared {
        config: shared.settings.config(),
        ..Prepared::default()
    };
    if matches!(
        action,
        Action::NewSession { .. } | Action::SetHarness { .. }
    ) {
        prepared.default_modes = shared.settings.config().agents.default_mode.clone();
    }
    if let Action::Send {
        text, attachments, ..
    } = action
    {
        // Reads the attachments from the store.
        prepared.content = Some(
            attach::check(&shared.paths, attachments)
                .map(|()| attach::content(&shared.paths, text, attachments))
                .map_err(|reason| Rejection::BadAttachment { reason }),
        );
    }
    match action {
        Action::NewSession {
            cwd,
            harness,
            resume,
            fork,
            ..
        } => {
            let profile = match crate::profile::for_new(shared, Path::new(cwd)) {
                Ok(profile) => profile,
                Err(reason) => {
                    prepared.allocated = Some(Err(Rejection::HarnessUnavailable {
                        harness: *harness,
                        reason,
                    }));
                    return Ok(prepared);
                }
            };
            let driver = match crate::harness::startable(*harness, &profile) {
                Ok(driver) => driver,
                Err(unavailable) => {
                    prepared.allocated = Some(Err(unavailable.into()));
                    return Ok(prepared);
                }
            };
            if resume
                .as_deref()
                .is_some_and(|id| !driver.valid_native_id(id))
            {
                return Err(format!("{resume:?} is not a {harness} session ID"));
            }
            if *fork {
                let tip = match (harness, resume) {
                    (_, None) => Err(Rejection::CannotFork {
                        reason: "there is no session to fork".into(),
                    }),
                    (Harness::Claude, Some(native)) => crate::fork::claude_tip(shared, native),
                    // No chasm session runs it yet, so the agent's own
                    // store is all there is to check.
                    (_, Some(native)) if driver.forks_whole() => driver
                        .fork_check(shared, "", native, crate::harness::ForkAt::Whole)
                        .map(|()| crate::fork::Past::whole())
                        .map_err(|reason| Rejection::CannotFork { reason }),
                    _ => Err(Rejection::CannotFork {
                        reason: format!("{} sessions can't be forked", harness.display_name()),
                    }),
                };
                match tip {
                    Ok(tip) => prepared.fork_tip = Some(tip),
                    Err(reason) => {
                        prepared.allocated = Some(Err(reason));
                        return Ok(prepared);
                    }
                }
            }
            // Before allocating, which leaves a directory to remove.
            prepared.owner = crate::layout::owner_of_new(shared, Path::new(cwd))?;
            prepared.allocated = Some(allocate(shared, cwd, &profile));
        }
        Action::ForkSession { session, at } => match crate::fork::prepare(shared, *session, at) {
            Ok(fork) => {
                prepared.owner = crate::layout::owner_of_new(shared, Path::new(&fork.cwd))?;
                prepared.allocated = Some(allocate(shared, &fork.cwd, &fork.profile));
                prepared.fork = Some(fork);
            }
            Err(reason) => prepared.allocated = Some(Err(reason)),
        },
        Action::HandOver { session, to } => match crate::handover::prepare(shared, *session, *to) {
            Ok(handover) => {
                prepared.owner = crate::layout::owner_of_new(shared, Path::new(&handover.cwd))?;
                prepared.allocated = Some(allocate(shared, &handover.cwd, &handover.profile));
                prepared.handover = Some(handover);
            }
            Err(reason) => prepared.allocated = Some(Err(reason)),
        },
        Action::SetHarness { session, .. } => {
            prepared.owner = crate::layout::owner_of(shared, *session)?;
        }
        Action::Rewind { session, to, files } => {
            prepared.rewind = Some(crate::rewind::prepare(shared, *session, to, *files));
        }
        // An undo answers once the files are back.
        Action::UndoRewind { session, rewind } => {
            prepared.undo = Some(crate::rewind::put_back(
                shared, action_id, *session, *rewind,
            ));
        }
        // A session's first prompt makes its harness the project's last
        // used; git is asked only for that one.
        Action::Send { session, .. }
            if !prompted(&shared.db(), &session.to_string()).map_err(|e| e.to_string())? =>
        {
            prepared.owner = crate::layout::owner_of(shared, *session)?;
        }
        Action::Layout(layout) => {
            prepared.owner = match crate::layout::shows_agent(layout) {
                Some(session) => crate::layout::owner_of(shared, session)?,
                None => None,
            };
            prepared.fresh = crate::layout::prepare(shared, layout, worktree.as_ref())?;
        }
        Action::ReopenTerminal {
            terminal,
            expected_run,
            fallback_to_worktree,
        } => {
            prepared.reopen = Some(terminal::prepare_reopen(
                shared,
                *terminal,
                *expected_run,
                *fallback_to_worktree,
            )?);
        }
        Action::EnsurePopup { worktree: w } => {
            if let Some(terminal::Target::Worktree(path)) = &worktree {
                prepared.popup = terminal::prepare_popup(shared, &w.project.0, path)?;
            }
        }
        _ => {}
    }
    prepared.worktree = worktree;
    Ok(prepared)
}

fn execute_with(
    shared: &Shared,
    action_id: ActionId,
    hash: &[u8],
    action: &Action,
    mut prepared: Prepared,
) -> (ActResult, Effects) {
    let mut fx = Effects::default();
    // Read without the database or state locks, which no actor waits on.
    let session = target(action).map(|s| s.to_string());
    let known = match &session {
        Some(s) => match session_row(&shared.db(), s) {
            Ok(row) => row.is_some(),
            Err(e) => return (internal(e), fx),
        },
        None => true,
    };
    // Before its state is read, so a write that state may miss shows.
    if let (Some(s), Action::StopAgent { .. }, true) = (&session, action, known) {
        prepared.stop_agent = match crate::idle_stop::writes_mark(&shared.db(), s) {
            Ok(writes_mark) => Some(StopAgentSeen {
                writes_mark,
                continuing: shared.settings.config().agents.auto_continue,
            }),
            Err(e) => return (internal(e), fx),
        };
    }
    let live = match &session {
        Some(s) if known && needs_live(action) => match shared.engine().live(s) {
            Ok(live) => Some(live),
            Err(e) => return (internal(e), fx),
        },
        _ => None,
    };

    let mut db = shared.db();
    let mut tx = match db.transaction_with_behavior(TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(e) => return (internal(e), fx),
    };
    match receipt(&tx, action_id, hash) {
        Ok(Some(result)) => return (result, Effects::default()),
        Ok(None) => {}
        Err(e) => return (internal(e), fx),
    }
    // A worktree operation without a receipt yet holds the ID.
    match crate::worktree::pending(&tx, action_id) {
        Ok(Some(_)) => return (rejected(Rejection::PayloadMismatch {}), fx),
        Ok(None) => {}
        Err(e) => return (internal(e), fx),
    }
    // Nothing starts in a worktree being removed.
    let starts_in = crate::removal::starts_in(
        &tx,
        action,
        match &prepared.allocated {
            Some(Ok((_, cwd, _))) => Some(cwd.as_str()),
            _ => None,
        },
        match &prepared.worktree {
            Some(terminal::Target::Worktree(path)) => Some(path.as_str()),
            _ => None,
        },
        matches!(prepared.fresh, Some(Ok(_))),
        match &prepared.reopen {
            Some(terminal::Reopen::In(cwd)) => Some(cwd.as_str()),
            _ => None,
        },
    )
    .and_then(|dirs| {
        for dir in dirs {
            if crate::removal::fenced(&tx, &dir)? {
                return Ok(true);
            }
        }
        Ok(false)
    });
    match starts_in {
        Ok(true) => {
            let result = rejected(Rejection::WorktreeBusy {});
            if let Err(e) = store_receipt(&tx, action_id, hash, &result).and_then(|()| tx.commit())
            {
                return (internal(e), Effects::default());
            }
            return (result, Effects::default());
        }
        Ok(false) => {}
        Err(e) => return (internal(e), fx),
    }
    let st = shared.state();
    // Again under the lock: a discard ([`crate::discard`]) may have
    // deleted it since.
    let known = match &session {
        Some(s) if known => match session_row(&tx, s) {
            Ok(row) => row.is_some(),
            Err(e) => return (internal(e), fx),
        },
        _ => known,
    };
    if let Action::Settle { session }
    | Action::StopAgent { session, .. }
    | Action::Rewind { session, .. } = action
    {
        prepared.resuming = shared.resuming(&session.to_string());
    }
    let result = if !st.global_blockers().is_empty() {
        Ok(rejected(Rejection::NotReady {}))
    } else if !known {
        Ok(rejected(Rejection::NotFound {}))
    } else {
        // A rejection keeps none of what deciding it wrote.
        tx.savepoint().and_then(|sp| {
            let result = decide(
                &sp,
                &st,
                action_id,
                action,
                live.as_ref(),
                prepared,
                &mut fx,
            )?;
            if matches!(result, ActResult::Done { .. }) {
                sp.commit()?;
            } else {
                // Rolled back, or the whole transaction is.
                sp.finish()?;
            }
            Ok(result)
        })
    };
    let result = match result {
        Ok(result) => result,
        Err(e) => return (internal(e), Effects::default()),
    };
    if matches!(result, ActResult::Rejected { .. }) {
        fx = Effects::default();
    }
    let retryable = matches!(
        result,
        ActResult::Rejected {
            reason: Rejection::NotReady {} | Rejection::StopPending {} | Rejection::Internal { .. }
        }
    );
    if retryable {
        // Nothing of it is committed.
        return (result, Effects::default());
    }
    if let Err(e) = store_receipt(&tx, action_id, hash, &result) {
        return (internal(e), Effects::default());
    }
    // Committed with the state lock held, so a run checked writable is
    // still attached when its row is.
    if let Err(e) = tx.commit() {
        return (internal(e), Effects::default());
    }
    drop(st);
    (result, fx)
}

/// Whether `action_id` has a receipt stored.
pub(crate) fn has_receipt(db: &Connection, action_id: ActionId) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM receipts WHERE action_id = ?1)",
        [action_id.to_string()],
        |r| r.get(0),
    )
}

/// Stores `result` as the receipt of `action_id`.
pub(crate) fn store_receipt(
    tx: &Connection,
    action_id: ActionId,
    hash: &[u8],
    result: &ActResult,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO receipts (action_id, payload_hash, result, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            action_id.to_string(),
            hash,
            serde_json::to_string(result).expect("a result encodes"),
            now_ms()
        ],
    )
    .map(drop)
}

/// The driver of `session`'s harness, or the rejection of an action on a
/// session of a harness chasmd can't drive.
/// Whether a run of `session` can start now, in its profile.
fn startable_now(
    tx: &Connection,
    config: &chasm_config::Config,
    session: &str,
) -> rusqlite::Result<Result<(), Rejection>> {
    let harness = crate::harness::session_harness(tx, session)?;
    Ok(crate::profile::of_session(tx, config, session)
        .map_err(|reason| Rejection::HarnessUnavailable { harness, reason })
        .and_then(|profile| {
            crate::harness::startable(harness, &profile)
                .map(drop)
                .map_err(Rejection::from)
        }))
}

fn driver_of(
    tx: &Connection,
    session: &str,
) -> rusqlite::Result<Result<&'static dyn HarnessDriver, Rejection>> {
    let harness = crate::harness::session_harness(tx, session)?;
    Ok(crate::harness::driver(harness).map_err(Rejection::from))
}

/// The chasm session, not settled, whose conversation is `harness`'s
/// session `native`: Show and Continue open it. Not one a rewind of it
/// went back from, which holds the prompts the rewind took out; until
/// the rewind is undone, that one is a conversation of its own.
pub(crate) fn owner_of_provider_session(
    db: &Connection,
    harness: Harness,
    native: &str,
) -> rusqlite::Result<Option<SessionId>> {
    let id: Option<String> = db
        .prepare_cached(
            "SELECT p.session_id FROM provider_sessions p \
             JOIN sessions s ON s.session_id = p.session_id \
             WHERE p.provider_session_id = ?1 AND coalesce(s.harness, ?3) = ?2 \
               AND NOT EXISTS (SELECT 1 FROM dispositions d \
                 WHERE d.session_id = p.session_id AND d.kind = 'settled') \
               AND NOT EXISTS (SELECT 1 FROM session_rewinds r \
                 WHERE r.session_id = p.session_id AND r.provider = p.provider_session_id)",
        )?
        .query_row(
            params![native, harness.as_str(), Harness::Claude.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id.and_then(|id| id.parse().ok()))
}

/// The chasm session, settled or not, that last ran `harness`'s session
/// `native`: a fork of it takes that session's choices.
fn fork_owner(
    tx: &Connection,
    harness: Harness,
    native: &str,
) -> rusqlite::Result<Option<SessionId>> {
    let id: Option<String> = tx
        .query_row(
            "SELECT p.session_id FROM provider_sessions p \
             JOIN sessions s ON s.session_id = p.session_id \
             WHERE p.provider_session_id = ?1 \
               AND coalesce(s.harness, ?3) = ?2 \
             ORDER BY s.created_at DESC LIMIT 1",
            params![native, harness.as_str(), Harness::Claude.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id.and_then(|id| id.parse().ok()))
}

/// A new session's row; its first run launches on its first prompt.
pub(crate) fn insert_session(
    tx: &Connection,
    session: SessionId,
    profile: &str,
    cwd: &str,
    harness: Harness,
    ask_approvals: bool,
    now: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO sessions \
         (session_id, profile_id, cwd, current_run, created_at, harness, ask_approvals) \
         VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6)",
        params![
            session.to_string(),
            profile,
            cwd,
            now,
            harness.as_str(),
            ask_approvals
        ],
    )
    .map(drop)
}

/// The mode a new session of `harness` starts in (`agents.default_mode`),
/// if one is configured.
pub(crate) fn default_mode(shared: &Shared, harness: Harness) -> Option<AgentMode> {
    (shared.settings.config().agents.default_mode)
        .get(&harness)
        .copied()
}

/// Puts a fresh session, just inserted, in `default`, the mode its
/// harness starts in: asking for approvals, asked for (`ask_approvals`),
/// overrides a default that bypasses them. Every fresh session takes it;
/// a fork or handover carries on its source's.
pub(crate) fn start_mode(
    tx: &Connection,
    session: SessionId,
    harness: Harness,
    ask_approvals: bool,
    default: Option<AgentMode>,
) -> rusqlite::Result<()> {
    match default {
        Some(mode) if takes_default(ask_approvals, mode) => put_in_mode(
            tx,
            &session.to_string(),
            harness,
            mode,
            ActionId(ulid::Ulid::generate()),
        ),
        _ => Ok(()),
    }
}

fn takes_default(ask_approvals: bool, default: AgentMode) -> bool {
    !(ask_approvals && default == AgentMode::Bypass)
}

/// Whether a fresh session of `harness` asks for approvals, as
/// [`start_mode`] leaves it.
pub(crate) fn starts_asking(
    harness: Harness,
    ask_approvals: bool,
    default: Option<AgentMode>,
) -> bool {
    match default {
        Some(mode) if harness.caps().approvals_mode && takes_default(ask_approvals, mode) => {
            mode != AgentMode::Bypass
        }
        _ => ask_approvals,
    }
}

/// Puts session `id`, of `harness`, in `mode` from its next turn: the
/// agent's own mode, for a harness whose agent switches between them, and
/// for one that takes the approvals mode at launch, asking for approvals
/// unless `mode` bypasses them; its running agent restarts for a change.
/// Chosen again, a mode is given again: the agent may have left it.
fn put_in_mode(
    tx: &Connection,
    id: &str,
    harness: Harness,
    mode: AgentMode,
    action_id: ActionId,
) -> rusqlite::Result<()> {
    if harness.agent_modes() {
        tx.execute(
            "UPDATE sessions SET mode = ?1, mode_action = ?2 WHERE session_id = ?3",
            params![mode.as_str(), action_id.to_string(), id],
        )?;
    }
    if harness.caps().approvals_mode {
        tx.execute(
            "UPDATE sessions SET ask_approvals = ?1 WHERE session_id = ?2",
            params![mode != AgentMode::Bypass, id],
        )?;
    }
    Ok(())
}

/// Makes `harness` the default of `project`'s next new session.
pub(crate) fn remember_harness(
    tx: &Connection,
    project: &ProjectId,
    harness: Harness,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE projects SET last_harness = ?1 WHERE project_id = ?2",
        params![harness.as_str(), project.0],
    )
    .map(drop)
}

/// Whether the session was ever sent a prompt or started a run: pruning
/// may leave no prompt of a session whose run ended.
fn prompted(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1) \
         OR EXISTS (SELECT 1 FROM sessions WHERE session_id = ?1 AND current_run IS NOT NULL)",
        [session],
        |r| r.get(0),
    )
}

/// The session's `(cwd, current_run)`.
fn session_row(
    db: &Connection,
    session: &str,
) -> rusqlite::Result<Option<(String, Option<String>)>> {
    db.query_row(
        "SELECT cwd, current_run FROM sessions WHERE session_id = ?1",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// What [`allocate`] made: a session's ID, canonical working directory
/// and profile.
pub(crate) type Allocated = (SessionId, String, String);

/// A new session's ID, canonical working directory and profile,
/// `profile`'s ID, with its runs directory made so its actor can start. A
/// crash before the commit leaves an empty directory no row names.
pub(crate) fn allocate(
    shared: &Shared,
    cwd: &str,
    profile: &Profile,
) -> Result<Allocated, Rejection> {
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return Err(Rejection::NotFound {});
    }
    let cwd = fs::canonicalize(path).map_err(|_| Rejection::NotFound {})?;
    if !cwd.is_dir() {
        return Err(Rejection::NotFound {});
    }
    let cwd = cwd.to_str().ok_or(Rejection::NotFound {})?.to_owned();
    let session = SessionId(ulid::Ulid::generate());
    let runs = chasm_run::run_dir(&shared.paths, &session.to_string(), "1");
    let runs = runs.parent().expect("a run directory has a parent");
    // Synced, so a committed session never lacks its directory, which is
    // how its actor knows it exists.
    crate::launch::create_dir_synced(runs).map_err(|e| Rejection::Internal {
        message: format!("cannot create {}: {e}", runs.display()),
    })?;
    Ok((session, cwd, profile.id.clone()))
}

/// Whether a run can be written to.
pub(crate) enum Writable {
    Yes(String),
    /// It isn't the session's current run, or its end is recorded.
    Gone,
    /// It may be written to later: chasmd isn't attached to it now, or the
    /// session is blocked.
    NotNow,
}

/// Whether `run` of `session` takes a write now: it is the session's
/// current run, with no end recorded and no stop asked for, attached and
/// not blocked.
pub(crate) fn writable(
    tx: &Connection,
    st: &State,
    session: &str,
    run: chasm_model::RunSeq,
) -> rusqlite::Result<Writable> {
    let current: Option<String> = tx
        .query_row(
            "SELECT current_run FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let seq = run;
    let run = run.to_string();
    // A run the user asked to stop takes nothing more.
    if current.as_deref() != Some(run.as_str())
        || seal::ended(tx, session, &run)?.is_some()
        || stop::is_stopped(tx, session, seq)?
    {
        return Ok(Writable::Gone);
    }
    let key = (session.to_owned(), run.clone());
    let attached = matches!(
        st.runs.get(&key).map(|r| &r.state),
        Some(RunPhase::Attached { .. })
    ) && st.conns.contains_key(&key)
        && st.session_blockers(session).is_empty();
    Ok(if attached {
        Writable::Yes(run)
    } else {
        Writable::NotNow
    })
}

/// Whether the session is blocked on a request chasm doesn't understand.
fn unsupported(live: &LiveState) -> bool {
    live.open_requests
        .iter()
        .any(|r| matches!(r.req, Request::Unsupported { .. }))
}

fn decide(
    tx: &Connection,
    st: &State,
    action_id: ActionId,
    action: &Action,
    live: Option<&LiveState>,
    prepared: Prepared,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    let Prepared {
        worktree: target,
        owner,
        allocated,
        fork,
        handover,
        fork_tip,
        fresh,
        reopen,
        popup,
        resuming,
        content,
        rewind: rewound,
        undo: put_back,
        default_modes,
        stop_agent: stop_seen,
        config: prepared_config,
    } = prepared;
    let target = target.as_ref();
    let default_live = LiveState::default();
    let live = live.unwrap_or(&default_live);
    let now = now_ms();
    Ok(match action {
        // Decided by `crate::aside` and `crate::history_delete`, which
        // have no transaction.
        Action::AskAside { .. }
        | Action::CloseAside { .. }
        | Action::UndoAside { .. }
        | Action::DeleteHistory { .. } => rejected(Rejection::Unsupported {}),
        Action::NewSession {
            harness,
            resume,
            ask_approvals,
            ..
        } => match allocated.expect("allocated before deciding") {
            // A chasm session runs it already: that one is the answer, and
            // no second session resumes the same conversation. A fork is a
            // conversation of its own.
            Ok(_)
                if fork_tip.is_none()
                    && let Some(existing) = resume
                        .as_deref()
                        .map(|native| owner_of_provider_session(tx, *harness, native))
                        .transpose()?
                        .flatten() =>
            {
                ActResult::Done {
                    created: Some(Created::Session { session: existing }),
                    draft_rev: None,
                }
            }
            // The session it forks from is putting files back for a
            // rewind not recorded yet: what it would copy is about to go.
            Ok(_)
                if fork_tip.is_some()
                    && let Some(native) = resume
                    && let Some(owner) = fork_owner(tx, *harness, native)?
                    && crate::rewind::stepping(tx, &owner.to_string())? =>
            {
                rejected(Rejection::WorktreeBusy {})
            }
            // A removal that ended since it was prepared took its
            // directory; one still running is fenced above.
            Ok((_, cwd, _)) if !Path::new(&cwd).is_dir() => rejected(match fork_tip {
                Some(_) => Rejection::CannotFork {
                    reason: format!("{cwd} is gone"),
                },
                None => Rejection::NotFound {},
            }),
            Ok((session, cwd, profile)) => {
                insert_session(tx, session, &profile, &cwd, *harness, *ask_approvals, now)?;
                start_mode(
                    tx,
                    session,
                    *harness,
                    *ask_approvals,
                    default_modes.get(harness).copied(),
                )?;
                if let (Some(native), Some(tip)) = (resume, &fork_tip) {
                    let owner = fork_owner(tx, *harness, native)?;
                    crate::fork::record_tip(tx, session, owner, native, tip, action_id)?;
                } else if let Some(native) = resume {
                    tx.execute(
                        "UPDATE sessions SET resume_from = ?1 WHERE session_id = ?2",
                        params![native, session.to_string()],
                    )?;
                    tx.execute(
                        "INSERT OR REPLACE INTO provider_sessions \
                         (provider_session_id, session_id) VALUES (?1, ?2)",
                        params![native, session.to_string()],
                    )?;
                }
                if let Some(owner) = &owner {
                    crate::layout::place_new_session(tx, owner, session)?;
                }
                ActResult::Done {
                    created: Some(Created::Session { session }),
                    draft_rev: None,
                }
            }
            Err(reason) => rejected(reason),
        },
        Action::ForkSession {
            session: source, ..
        } => match (allocated.expect("allocated before deciding"), fork) {
            // A removal that ended since it was prepared took its
            // directory; one still running is fenced above.
            (Ok((_, cwd, _)), Some(_)) if !Path::new(&cwd).is_dir() => {
                rejected(Rejection::CannotFork {
                    reason: format!("{cwd} is gone"),
                })
            }
            // Putting files back for a rewind not recorded yet: what it
            // would copy is about to go.
            (Ok(_), Some(_)) if crate::rewind::stepping(tx, &source.to_string())? => {
                rejected(Rejection::WorktreeBusy {})
            }
            (Ok((session, cwd, profile)), Some(fork)) => {
                insert_session(
                    tx,
                    session,
                    &profile,
                    &cwd,
                    fork.harness,
                    fork.ask_approvals,
                    now,
                )?;
                crate::fork::record(tx, session, *source, &fork, action_id)?;
                if let Some(owner) = &owner {
                    crate::layout::place_new_session(tx, owner, session)?;
                }
                ActResult::Done {
                    created: Some(Created::Session { session }),
                    draft_rev: None,
                }
            }
            (Err(reason), _) => rejected(reason),
            (Ok(_), None) => unreachable!("a fork is allocated with what it copies"),
        },
        Action::HandOver {
            session: source,
            to,
        } => match (allocated.expect("allocated before deciding"), handover) {
            // A removal that ended since it was prepared took its
            // directory; one still running is fenced above.
            (Ok((_, cwd, _)), Some(_)) if !Path::new(&cwd).is_dir() => {
                rejected(Rejection::CannotHandOver {
                    reason: format!("{cwd} is gone"),
                })
            }
            // Its conversation changed, or is about to, since it was
            // copied.
            (Ok(_), Some(handover))
                if crate::handover::mark(tx, &source.to_string())? != handover.mark
                    || crate::handover::prompting(tx, &source.to_string())? =>
            {
                rejected(Rejection::Busy {
                    reason: BusyReason::Prompt {},
                })
            }
            (Ok((session, cwd, profile)), Some(handover)) => {
                insert_session(
                    tx,
                    session,
                    &profile,
                    &cwd,
                    *to,
                    handover.ask_approvals,
                    now,
                )?;
                crate::handover::record(tx, session, *source, &handover, action_id)?;
                fx.schedule = true;
                if let Some(owner) = &owner {
                    crate::layout::place_new_session(tx, owner, session)?;
                }
                ActResult::Done {
                    created: Some(Created::Session { session }),
                    draft_rev: None,
                }
            }
            (Err(reason), _) => rejected(reason),
            (Ok(_), None) => unreachable!("a handover is allocated with what it carries"),
        },
        Action::CreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. }
        | Action::UnlockWorktree { .. } => unreachable!("decided by crate::worktree"),
        Action::OpenProject { .. } => unreachable!("decided by open_project"),
        Action::DismissRunaway { .. } => unreachable!("decided by dismiss_runaway"),
        Action::StopProcesses { .. } => unreachable!("decided by removal::stop_processes"),
        Action::StopJob { .. } => unreachable!("decided by stop_job::stop"),
        Action::SetDefaultMode { .. } => unreachable!("decided by config::set_default_mode"),
        Action::Layout(layout) => {
            let (terminals, discarded) = (&mut fx.terminals, &mut fx.discarded);
            crate::layout::decide(
                tx,
                layout,
                target,
                owner.as_ref(),
                fresh,
                terminals,
                discarded,
            )?
        }
        Action::CreateShell { .. }
        | Action::EnsurePopup { .. }
        | Action::RunPopup { .. }
        | Action::CloseTerminal { .. }
        | Action::ReopenTerminal { .. } => {
            terminal::decide(tx, action, target, reopen, popup, &mut fx.terminals)?
        }
        Action::SetUiState { ui_state } => {
            if !crate::layout::ui_state_fits(tx, ui_state)? {
                return Ok(rejected(Rejection::LayoutLimit {}));
            }
            tx.execute(
                "INSERT INTO ui_state (id, blob) VALUES (1, ?1) \
                 ON CONFLICT (id) DO UPDATE SET blob = excluded.blob",
                [ui_state],
            )?;
            done()
        }
        Action::SetDraft {
            session,
            text,
            attachments,
            base_rev,
        } => {
            if let Err(reason) = attach::check_refs(attachments) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            let session = session.to_string();
            let current = draft(tx, &session)?.unwrap_or(empty_draft());
            if current.rev != *base_rev {
                return Ok(rejected(Rejection::DraftConflict { current }));
            }
            let rev = DraftRev(current.rev.0 + 1);
            set_draft(tx, &session, rev, text, attachments)?;
            ActResult::Done {
                created: None,
                draft_rev: Some(rev),
            }
        }
        Action::StashDraft {
            session,
            text,
            attachments,
            consumes_draft_rev,
        } => {
            if text.trim().is_empty() && attachments.is_empty() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            if let Err(reason) = attach::check_refs(attachments) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            let session = session.to_string();
            let mut draft_rev = None;
            if let Some(rev) = consumes_draft_rev {
                let current = draft(tx, &session)?.unwrap_or(empty_draft());
                if current.rev != *rev {
                    return Ok(rejected(Rejection::DraftConflict { current }));
                }
                let next = DraftRev(rev.0 + 1);
                set_draft(tx, &session, next, "", &[])?;
                draft_rev = Some(next);
            }
            push_stash(tx, &session, action_id, text, attachments, now)?;
            ActResult::Done {
                created: None,
                draft_rev,
            }
        }
        Action::RestoreStashed {
            session,
            stash,
            base_rev,
        } => {
            let session = session.to_string();
            let Some((text, attachments)) = stashed(tx, &session, *stash)? else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let current = draft(tx, &session)?.unwrap_or(empty_draft());
            if current.rev != *base_rev {
                return Ok(rejected(Rejection::DraftConflict { current }));
            }
            if let Err(reason) = attach::check_refs(&attachments) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            drop_stash(tx, &session, *stash)?;
            if !current.is_blank() {
                push_stash(
                    tx,
                    &session,
                    action_id,
                    &current.text,
                    &current.attachments,
                    now,
                )?;
            }
            let rev = DraftRev(current.rev.0 + 1);
            set_draft(tx, &session, rev, &text, &attachments)?;
            ActResult::Done {
                created: None,
                draft_rev: Some(rev),
            }
        }
        Action::DropStashed { session, stash } => {
            if !drop_stash(tx, &session.to_string(), *stash)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::Send {
            session,
            text,
            attachments,
            mode,
            consumes_draft_rev,
            from,
        } => {
            if let Some(reason) = fenced(tx, &session.to_string())? {
                return Ok(rejected(reason));
            }
            if unsupported(live) {
                return Ok(rejected(Rejection::UnsupportedRequest {}));
            }
            let driver = match driver_of(tx, &session.to_string())? {
                Ok(driver) => driver,
                Err(reason) => return Ok(rejected(reason)),
            };
            // A prompt to a session with no live run starts one.
            if !matches!(live.run, RunState::Running { .. })
                && let Err(reason) = startable_now(tx, &prepared_config, &session.to_string())?
            {
                return Ok(rejected(reason));
            }
            let content = match content.expect("prepared before deciding") {
                Ok(content) => content,
                Err(reason) => return Ok(rejected(reason)),
            };
            let env = crate::profile::of_session(tx, &prepared_config, &session.to_string())
                .map(|p| p.harness_env())
                .unwrap_or_default();
            if !crate::harness::prompt_fits(driver, action_id, &content, MAX_WRITE, &env) {
                return Ok(rejected(Rejection::BadAttachment {
                    reason: format!("the prompt is over the {MAX_WRITE}-byte limit"),
                }));
            }
            let session = session.to_string();
            let mut draft_rev = None;
            if let Some(rev) = consumes_draft_rev {
                let current = draft(tx, &session)?.unwrap_or(empty_draft());
                if current.rev != *rev {
                    return Ok(rejected(Rejection::DraftConflict { current }));
                }
                let next = DraftRev(rev.0 + 1);
                set_draft(tx, &session, next, "", &[])?;
                draft_rev = Some(next);
            }
            if let Some(owner) = &owner
                && !prompted(tx, &session)?
            {
                let harness = crate::harness::session_harness(tx, &session)?;
                remember_harness(tx, &owner.project, harness)?;
                fx.projects = true;
            }
            queue(
                tx,
                action_id,
                &session,
                text,
                attachments,
                *mode,
                from.map(|session| PromptSource::Agent { session }),
                now,
            )?;
            fx.poke = true;
            ActResult::Done {
                created: None,
                draft_rev,
            }
        }
        Action::AddHeartbeat {
            session,
            prompt,
            name,
            cadence,
            expires_in_ms,
            max_runs,
            from,
        } => {
            let id = session.to_string();
            if let Some(reason) = fenced(tx, &id)? {
                return Ok(rejected(reason));
            }
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            match crate::schedule::add(
                tx,
                &id,
                prompt,
                name.as_deref(),
                *cadence,
                *expires_in_ms,
                *max_runs,
                *from,
                now,
            )? {
                Ok(heartbeat) => {
                    fx.schedule = true;
                    ActResult::Done {
                        created: Some(Created::Heartbeat { id: heartbeat }),
                        draft_rev: None,
                    }
                }
                Err(reason) => rejected(Rejection::BadHeartbeat { reason }),
            }
        }
        Action::RemoveHeartbeat { session, heartbeat } => {
            if crate::schedule::remove(tx, &session.to_string(), heartbeat, now)? {
                fx.schedule = true;
                done()
            } else {
                rejected(Rejection::NotFound {})
            }
        }
        Action::MarkSeen { session, turn } => {
            // Unnamed, the latest ended turn: never one still running, whose
            // finish the user hasn't seen.
            let latest = live.last_turn_end.as_ref().map(|end| end.turn);
            let Some(turn) = turn.or(latest) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            if turn.run.0 == 0 || turn.n == 0 || live.last_turn.is_none_or(|last| turn > last) {
                return Ok(rejected(Rejection::NotFound {}));
            }
            tx.execute(
                "INSERT INTO seen_marks (session_id, run, turn) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (session_id) DO UPDATE SET run = excluded.run, turn = excluded.turn \
                 WHERE (excluded.run, excluded.turn) > (seen_marks.run, seen_marks.turn)",
                params![session.to_string(), turn.run.0, turn.n],
            )?;
            done()
        }
        Action::MarkUnread { session } => {
            if !crate::publish::completed(live) {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            // With no seen mark, the latest turn is unseen.
            tx.execute(
                "DELETE FROM seen_marks WHERE session_id = ?1",
                [session.to_string()],
            )?;
            done()
        }
        Action::Approve { session, request }
        | Action::ApproveAlways { session, request }
        | Action::Deny {
            session, request, ..
        }
        | Action::Answer {
            session, request, ..
        } => answer(
            tx,
            st,
            action_id,
            action,
            &session.to_string(),
            request,
            live,
            fx,
        )?,
        Action::Interrupt { session, turn } => {
            let session = session.to_string();
            let TurnState::Running { turn: t, cause, .. } = &live.turn else {
                return Ok(rejected(Rejection::NotCurrentTurn {}));
            };
            if t != turn {
                return Ok(rejected(Rejection::NotCurrentTurn {}));
            }
            let run = match writable(tx, st, &session, turn.run)? {
                Writable::Yes(run) => run,
                Writable::Gone => return Ok(rejected(Rejection::NotCurrentTurn {})),
                Writable::NotNow => return Ok(rejected(Rejection::RunUnavailable {})),
            };
            // One per action: interrupting again after one that went
            // nowhere writes again.
            let driver = match driver_of(tx, &session)? {
                Ok(driver) => driver,
                Err(reason) => return Ok(rejected(reason)),
            };
            let intent = format!("interrupt:{session}:{run}:{}:{action_id}", turn.n);
            let ready = live.ready_session(turn.run);
            let native = live.native_turn.as_deref();
            let Some(stop) = driver.interrupt(&intent, cause, ready, native) else {
                return Ok(rejected(Rejection::RunUnavailable {}));
            };
            // An agent that would keep waiting on its requests is told no
            // first.
            let mut payload = Vec::new();
            if driver.interrupt_refuses_requests() {
                for open in live.open_requests.iter().filter(|r| r.id.run == turn.run) {
                    payload.extend(
                        driver
                            .reply(&open.id.provider, &open.req, crate::harness::Reply::Refuse)
                            .unwrap_or_default(),
                    );
                }
            }
            payload.extend(stop);
            write(tx, &intent, &session, &run, &payload, action_id, fx)?
        }
        Action::StopTask { session, run, task } => {
            if unsupported(live) {
                return Ok(rejected(Rejection::UnsupportedRequest {}));
            }
            let session = session.to_string();
            let running = matches!(live.run, RunState::Running { run: r } if r == *run)
                && live
                    .tasks
                    .iter()
                    .any(|t| t.id == *task && t.status == TaskStatus::Running);
            if !running {
                return Ok(rejected(Rejection::TaskNotRunning {}));
            }
            let run = match writable(tx, st, &session, *run)? {
                Writable::Yes(run) => run,
                Writable::Gone => return Ok(rejected(Rejection::TaskNotRunning {})),
                Writable::NotNow => return Ok(rejected(Rejection::RunUnavailable {})),
            };
            let driver = match driver_of(tx, &session)? {
                Ok(driver) => driver,
                Err(reason) => return Ok(rejected(reason)),
            };
            let intent = format!("stop_task:{session}:{run}:{}:{action_id}", task.0);
            let Some(payload) = driver.stop_task(&intent, task) else {
                return Ok(rejected(Rejection::Unsupported {}));
            };
            write(tx, &intent, &session, &run, &payload, action_id, fx)?
        }
        Action::Resend { session, intent_id } | Action::Discard { session, intent_id } => {
            let session = session.to_string();
            // Only prompts are sent again or discarded.
            type Row = (String, Option<String>, String, String, Option<String>);
            let row: Option<Row> = tx
                .query_row(
                    "SELECT o.status, o.retired_by, p.text, p.attachments, p.source \
                     FROM outbox o JOIN prompts p ON p.intent_id = o.intent_id \
                     WHERE o.intent_id = ?1 AND o.session_id = ?2",
                    [intent_id, &session],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let Some((status, retired, text, attachments, from)) = row else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            if retired.is_some() || !matches!(status.as_str(), "uncertain" | "failed" | "unsent") {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            if matches!(action, Action::Resend { .. })
                && let Some(reason) = fenced(tx, &session)?
            {
                return Ok(rejected(reason));
            }
            tx.execute(
                "UPDATE outbox SET retired_by = ?1 WHERE intent_id = ?2",
                params![action_id.to_string(), intent_id],
            )?;
            if matches!(action, Action::Resend { .. }) {
                let attachments = attach::from_json(&attachments);
                queue(
                    tx,
                    action_id,
                    &session,
                    &text,
                    &attachments,
                    SendMode::Queue,
                    // Sent again for whoever sent it.
                    from.as_deref().and_then(crate::prompts::source),
                    now,
                )?;
                fx.poke = true;
            }
            done()
        }
        Action::EditQueued {
            session,
            prompt,
            base_rev,
        } => {
            let session = session.to_string();
            let (text, attachments) = match queued_text(tx, &session, *prompt)? {
                Ok(queued) => queued,
                Err(reason) => return Ok(rejected(reason)),
            };
            let current = draft(tx, &session)?.unwrap_or(empty_draft());
            if current.rev != *base_rev {
                return Ok(rejected(Rejection::DraftConflict { current }));
            }
            let rev = DraftRev(current.rev.0 + 1);
            let text = if current.text.is_empty() {
                text
            } else {
                format!("{}\n\n{text}", current.text)
            };
            let mut merged = current.attachments;
            merged.extend(attachments);
            if let Err(reason) = attach::check_refs(&merged) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            set_draft(tx, &session, rev, &text, &merged)?;
            unqueue(tx, &session, *prompt)?;
            ActResult::Done {
                created: None,
                draft_rev: Some(rev),
            }
        }
        Action::SendQueuedNow { session, prompt } => {
            let session = session.to_string();
            if let Err(reason) = queued_text(tx, &session, *prompt)? {
                return Ok(rejected(reason));
            }
            if let Some(reason) = fenced(tx, &session)? {
                return Ok(rejected(reason));
            }
            if unsupported(live) {
                return Ok(rejected(Rejection::UnsupportedRequest {}));
            }
            // Sent while the current run has ended, it resumes the session
            // as a new prompt would.
            let resume_from = resume_mark(tx, &session)?;
            // First in the queue, below every prompt's `seq`, and a steer.
            tx.execute(
                "UPDATE prompts SET mode = 'steer', resume_from = coalesce(?3, resume_from), \
                 seq = (SELECT min(seq) - 1 FROM prompts) \
                 WHERE session_id = ?1 AND action_id = ?2 AND status = 'queued'",
                params![session, prompt.to_string(), resume_from],
            )?;
            fx.poke = true;
            done()
        }
        Action::RemoveQueued { session, prompt } => {
            let session = session.to_string();
            if let Err(reason) = queued_text(tx, &session, *prompt)? {
                return Ok(rejected(reason));
            }
            unqueue(tx, &session, *prompt)?;
            // The rest of the queue may go now.
            fx.poke = true;
            done()
        }
        Action::MoveQueued {
            session,
            prompt,
            to,
        } => {
            let session = session.to_string();
            let (QueuePlace::Before(anchor) | QueuePlace::After(anchor)) = *to;
            for id in [*prompt, anchor] {
                if let Err(reason) = queued_text(tx, &session, id)? {
                    return Ok(rejected(reason));
                }
            }
            if anchor == *prompt {
                return Ok(rejected(Rejection::NotFound {}));
            }
            move_queued(tx, &session, *prompt, *to)?;
            // The head of the queue may have changed.
            fx.poke = true;
            done()
        }
        Action::Snooze { session, until } => {
            if disposition::is_settled(tx, &session.to_string())? {
                return Ok(rejected(Rejection::Settled {}));
            }
            if matches!(until, SnoozeUntil::Deadline { at_ms } if *at_ms <= now) {
                return Ok(rejected(Rejection::Expired {}));
            }
            // The urgent causes open now don't wake it; any other does.
            let baseline: Vec<String> = SessionFacts::from_live(session, live, now)
                .in_force_at(now)
                .filter(|a| a.rank == AttentionRank::NeedsYou)
                .map(|a| a.cause_id.clone())
                .collect();
            let session = session.to_string();
            disposition::snooze(tx, &session, *until, &baseline, action_id, now)?;
            done()
        }
        Action::Wake { session } => {
            disposition::wake(tx, &session.to_string())?;
            done()
        }
        Action::UndoSnooze { session, snooze } => {
            if !has_receipt(tx, *snooze)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            if !disposition::undo(tx, &session.to_string(), *snooze, now)? {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            done()
        }
        Action::Settle { session } => settle(tx, st, action_id, *session, live, resuming, now, fx)?,
        Action::StopAgent {
            session,
            expected_run,
        } => stop_agent(
            tx,
            st,
            (*session, *expected_run),
            live,
            stop_seen,
            resuming,
            now,
            fx,
        )?,
        Action::DiscardUntouched {} => {
            fx.discarded = crate::discard::discard_all(tx)?;
            done()
        }
        Action::RenameSession { session, title } => {
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            let title: String = title.chars().take(RENAMED_MAX).collect();
            let renamed = tx.execute(
                "UPDATE sessions SET renamed = ?2 WHERE session_id = ?1",
                params![session.to_string(), Some(title).filter(|t| !t.is_empty())],
            )?;
            if renamed == 0 {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::Rewind { session, .. } => match rewound.expect("prepared before deciding") {
            Ok(prepared) => rewind(
                tx, st, action_id, *session, live, prepared, resuming, now, fx,
            )?,
            Err(reason) => rejected(reason),
        },
        Action::UndoRewind { session, rewind } => {
            let put_back = match put_back.expect("prepared before deciding") {
                Ok(put_back) => put_back,
                Err(reason) => return Ok(rejected(reason)),
            };
            match crate::rewind::undo(tx, &session.to_string(), *rewind, put_back)? {
                Ok(undone) => {
                    fx.undone = Some(undone);
                    done()
                }
                Err(reason) => rejected(reason),
            }
        }
        Action::UndoSettle { session, settle } => {
            let session = session.to_string();
            if !has_receipt(tx, *settle)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            // A later settle's stop doesn't make a stale undo wait.
            if !disposition::settled_by(tx, &session, *settle)? {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            restore(tx, &session)?
        }
        Action::Restore { session } => {
            let session = session.to_string();
            if !disposition::is_settled(tx, &session)? {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            restore(tx, &session)?
        }
        Action::SetHarness { session, harness } => {
            let id = session.to_string();
            let Some((_, run)) = session_row(tx, &id)? else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let prompts: i64 = tx.query_row(
                "SELECT COUNT(*) FROM prompts WHERE session_id = ?1",
                [&id],
                |r| r.get(0),
            )?;
            if run.is_some() || prompts > 0 {
                let reason = if run.is_some() {
                    BusyReason::Turn {}
                } else {
                    BusyReason::Prompt {}
                };
                return Ok(rejected(Rejection::Busy { reason }));
            }
            if crate::disposition::is_settled(tx, &id)? {
                return Ok(rejected(Rejection::Settled {}));
            }
            // It continues a conversation of its own harness, or one handed
            // over from this one.
            let resumes: bool = tx.query_row(
                "SELECT resume_from IS NOT NULL \
                 OR EXISTS (SELECT 1 FROM session_handovers \
                            WHERE session_id = ?1 AND source_harness = ?2) \
                 FROM sessions WHERE session_id = ?1",
                params![id, harness.as_str()],
                |r| r.get(0),
            )?;
            if resumes {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            let started = crate::profile::of_session(tx, &prepared_config, &id)
                .map_err(|reason| Rejection::HarnessUnavailable {
                    harness: *harness,
                    reason,
                })
                .and_then(|profile| {
                    crate::harness::startable(*harness, &profile).map_err(Rejection::from)
                });
            if let Err(reason) = started {
                return Ok(rejected(reason));
            }
            let was = crate::harness::session_harness(tx, &id)?;
            // Another harness's choices mean nothing to it, its approvals
            // included: it starts as its own default has it.
            tx.execute(
                "UPDATE sessions SET model = NULL, model_action = NULL, mode = NULL, \
                 mode_action = NULL, effort = NULL, effort_action = NULL, ask_approvals = 0 \
                 WHERE session_id = ?2 AND harness != ?1",
                params![harness.as_str(), id],
            )?;
            tx.execute(
                "UPDATE sessions SET harness = ?1 WHERE session_id = ?2",
                params![harness.as_str(), id],
            )?;
            if was != *harness
                && let Some(&mode) = default_modes.get(harness)
            {
                put_in_mode(tx, &id, *harness, mode, action_id)?;
            }
            if let Some(owner) = &owner {
                remember_harness(tx, &owner.project, *harness)?;
                fx.projects = true;
            }
            done()
        }
        Action::SetApprovals { session, mode } => {
            let id = session.to_string();
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            if !crate::harness::session_harness(tx, &id)?
                .caps()
                .approvals_mode
            {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            // Skipping approvals is bypassing permissions, which leaves
            // the agent's own mode as it is.
            tx.execute(
                "UPDATE sessions SET ask_approvals = ?1 WHERE session_id = ?2",
                params![*mode == chasm_model::ApprovalMode::Ask, id],
            )?;
            // A running agent restarts with it.
            fx.poke = true;
            done()
        }
        // The scheduler gives the choice to the session's run between
        // turns ([`crate::scheduler`]).
        Action::SetModel { session, model } => {
            let id = session.to_string();
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            let harness = crate::harness::session_harness(tx, &id)?;
            let caps = harness.caps();
            let offered = if caps.reported_models {
                live.models.iter().any(|m| m.id == *model)
            } else {
                harness.models().iter().any(|m| m.id == model)
            };
            if !caps.model_picker || !offered {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            // The choice already made stands: its run was given it, or will be.
            let changed = tx.execute(
                "UPDATE sessions SET model = ?1, model_action = ?2 \
                 WHERE session_id = ?3 AND model IS NOT ?1",
                params![model, action_id.to_string(), id],
            )?;
            fx.poke = changed > 0;
            done()
        }
        Action::SetMode { session, mode } => {
            let id = session.to_string();
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            let harness = crate::harness::session_harness(tx, &id)?;
            if !harness.modes().contains(mode) {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            put_in_mode(tx, &id, harness, *mode, action_id)?;
            fx.poke = true;
            done()
        }
        Action::SetEffort { session, effort } => {
            let id = session.to_string();
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            let harness = crate::harness::session_harness(tx, &id)?;
            // An agent that lists its models takes an effort the model its
            // next turn runs on offers: the one chosen, else its own.
            let offered = if harness.caps().reported_models {
                let chosen: Option<String> = tx.query_row(
                    "SELECT model FROM sessions WHERE session_id = ?1",
                    [&id],
                    |r| r.get(0),
                )?;
                chosen
                    .as_deref()
                    .or(live.model.as_deref())
                    .and_then(|m| live.model_option(m))
                    .is_some_and(|m| m.efforts.contains(effort))
            } else {
                harness.efforts().contains(&effort.as_str())
            };
            if !offered {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            // Chosen again, it is given again, as a mode is.
            tx.execute(
                "UPDATE sessions SET effort = ?1, effort_action = ?2 WHERE session_id = ?3",
                params![effort, action_id.to_string(), id],
            )?;
            fx.poke = true;
            done()
        }
    })
}

/// Whether nothing `session` does could race a stop of its run: no
/// request is open, no turn runs and no prompt is queued or on its way,
/// and its worktree's setup doesn't hold it. Returns its current run and
/// whether that is running.
fn quiet(
    tx: &Connection,
    st: &State,
    session: &str,
    live: &LiveState,
    resuming: bool,
) -> rusqlite::Result<Result<(Option<String>, bool), Rejection>> {
    let busy = |reason| Ok(Err(Rejection::Busy { reason }));
    let current = session_row(tx, session)?.and_then(|(_, run)| run);
    let running = match &current {
        Some(run) if seal::ended(tx, session, run)?.is_none() => Some(run.as_str()),
        _ => None,
    };
    if let Some(run) = running {
        let seq = crate::source::parse_run(run)
            .ok_or_else(|| rusqlite::Error::InvalidColumnName(format!("current_run {run:?}")))?;
        // A run shows in the evidence from its first line on.
        let seen = match live.run {
            RunState::Running { run } => run == seq,
            RunState::NotStarted {} => true,
            RunState::Ended { run, .. } => run < seq,
        };
        // Starting, unattached or blocked, its evidence may be behind. A
        // run already being stopped takes no write, attached or not.
        let attached = stop::is_stopped(tx, session, seq)?
            || matches!(writable(tx, st, session, seq)?, Writable::Yes(_));
        if !seen || !attached {
            return Ok(Err(Rejection::RunUnavailable {}));
        }
        if !live.open_requests.is_empty() {
            return busy(BusyReason::Request {});
        }
        if matches!(live.turn, TurnState::Running { .. }) {
            return busy(BusyReason::Turn {});
        }
        let on_its_way: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE session_id = ?1 AND run_id = ?2 \
             AND status = 'pending' AND kind IN ('user', 'raw'))",
            [session, run],
            |r| r.get(0),
        )?;
        if on_its_way || crate::scheduler::in_flight(tx, session, run, live)? {
            return busy(BusyReason::Prompt {});
        }
    } else if resuming {
        // Its next run is being started.
        return Ok(Err(Rejection::RunUnavailable {}));
    }
    // Its worktree's setup holds it; the setup's checklist ends that.
    if crate::worktree::holds(tx, session)? {
        return Ok(Err(Rejection::WorktreeBusy {}));
    }
    let queued: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 AND status = 'queued')",
        [session],
        |r| r.get(0),
    )?;
    if queued {
        return busy(BusyReason::Prompt {});
    }
    let running = running.is_some();
    Ok(Ok((current, running)))
}

/// Stops the process of `id`'s current run, if nothing could need it:
/// besides what [`quiet`] checks, a background task it started.
#[allow(clippy::too_many_arguments)]
fn stop_agent(
    tx: &Connection,
    st: &State,
    (id, expected): (SessionId, Option<chasm_model::RunSeq>),
    live: &LiveState,
    seen: Option<StopAgentSeen>,
    resuming: bool,
    now: i64,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    let session = id.to_string();
    if disposition::is_settled(tx, &session)? {
        return Ok(rejected(Rejection::Settled {}));
    }
    if crate::rewind::stepping(tx, &session)? || crate::removal::holds_session(tx, &session)? {
        return Ok(rejected(Rejection::WorktreeBusy {}));
    }
    // The run the caller saw is over, whatever runs now.
    if let Some(expected) = expected {
        let current = session_row(tx, &session)?.and_then(|(_, run)| run);
        if current.as_deref().and_then(crate::source::parse_run) != Some(expected) {
            return Ok(rejected(Rejection::AlreadyResolved {}));
        }
    }
    let (current, running) = match quiet(tx, st, &session, live, resuming)? {
        Ok(found) => found,
        Err(reason) => return Ok(rejected(reason)),
    };
    let Some(run) = current.filter(|_| running) else {
        return Ok(rejected(Rejection::AlreadyResolved {}));
    };
    let seq = crate::source::parse_run(&run)
        .ok_or_else(|| rusqlite::Error::InvalidColumnName(format!("current_run {run:?}")))?;
    // A stop already asked for, a user's, an idle one or a restart's,
    // is left as it was asked.
    if stop::is_stopped(tx, &session, seq)? {
        return Ok(rejected(Rejection::StopPending {}));
    }
    let busy = |reason| Ok(rejected(Rejection::Busy { reason }));
    // Written to since its state was read: a prompt it may not show yet.
    let mark = crate::idle_stop::writes_mark(tx, &session)?;
    if seen.is_none_or(|s| s.writes_mark != mark) {
        return busy(BusyReason::Prompt {});
    }
    if live.tasks.iter().any(|t| t.status == TaskStatus::Running) {
        return busy(BusyReason::Task {});
    }
    // As the idle stop: a run that named no provider session can't be
    // resumed, and a turn a rate limit failed is still to be continued.
    if live.provider_session.is_none() {
        return Ok(rejected(Rejection::RunUnavailable {}));
    }
    let limited = live
        .rate_limit_rejection
        .as_ref()
        .is_some_and(|ep| ep.run == seq && ep.active_at(now));
    if limited
        || (seen.is_some_and(|s| s.continuing) && crate::auto_continue::pending(live, seq, now))
    {
        return busy(BusyReason::Turn {});
    }
    match stop::request(tx, &session, &run, now) {
        Ok(stop::Requested::Accepted | stop::Requested::Again { completed: false }) => {
            fx.stop = Some((session, run));
        }
        Ok(stop::Requested::Again { completed: true } | stop::Requested::Ended) => {
            return Ok(rejected(Rejection::AlreadyResolved {}));
        }
        Err(e) => return Ok(internal(e)),
    }
    Ok(done())
}

/// Rewinds `id` as `prepared` says, if nothing it does could race the
/// stop of its run, which the rewind ends.
#[allow(clippy::too_many_arguments)]
fn rewind(
    tx: &Connection,
    st: &State,
    action_id: ActionId,
    id: SessionId,
    live: &LiveState,
    prepared: crate::rewind::Prepared,
    resuming: bool,
    now: i64,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    let session = id.to_string();
    if disposition::is_settled(tx, &session)? {
        return Ok(rejected(Rejection::Settled {}));
    }
    if stop::pending(tx, &session)?.is_some() {
        return Ok(rejected(Rejection::StopPending {}));
    }
    let (current, running) = match quiet(tx, st, &session, live, resuming)? {
        Ok(found) => found,
        Err(reason) => return Ok(rejected(reason)),
    };
    let Some(current) = current else {
        return Ok(rejected(Rejection::NotFound {}));
    };
    let after_run = crate::source::parse_run(&current)
        .ok_or_else(|| rusqlite::Error::InvalidColumnName(format!("current_run {current:?}")))?;
    // The prompt was found before the transaction: a run since would hold
    // a later prompt, which `quiet` refuses, or none, which is harmless.
    if prepared.target.cut_run > after_run {
        return Ok(rejected(Rejection::NotFound {}));
    }
    // Another rewind since may have taken the prompt out, or be putting
    // files back before it is recorded.
    let t = &prepared.target;
    if crate::rewind::stepping(tx, &session)? {
        return Ok(rejected(Rejection::WorktreeBusy {}));
    }
    if !crate::rewind::kept(tx, &session, t.cut_run, t.cut_seq)? {
        return Ok(rejected(Rejection::NotFound {}));
    }
    let plan = crate::rewind::Plan::new(t, after_run);
    match &prepared.files {
        None => crate::rewind::record(
            tx,
            action_id,
            &session,
            &plan,
            &chasm_model::RewoundFiles::Kept {},
            None,
            None,
            now,
        )?,
        // Nothing else changes the files there meanwhile.
        Some(files)
            if crate::removal::fenced(tx, &files.top)?
                || crate::worktree::running_in(tx, &files.top)? =>
        {
            return Ok(rejected(Rejection::WorktreeBusy {}));
        }
        Some(files) => crate::rewind::begin(tx, action_id, &session, plan, files, now)?,
    }
    if running {
        match stop::request(tx, &session, &current, now) {
            Ok(stop::Requested::Accepted | stop::Requested::Again { completed: false }) => {
                fx.stop = Some((session.clone(), current.clone()));
            }
            Ok(stop::Requested::Again { completed: true } | stop::Requested::Ended) => {}
            Err(e) => return Ok(internal(e)),
        }
    }
    fx.rewound = Some((action_id, prepared.files.is_some()));
    Ok(done())
}

/// Settles `session`, if nothing it does could race its stop: see the
/// module documentation.
#[allow(clippy::too_many_arguments)]
fn settle(
    tx: &Connection,
    st: &State,
    action_id: ActionId,
    id: SessionId,
    live: &LiveState,
    resuming: bool,
    now: i64,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    let session = id.to_string();
    if disposition::is_settled(tx, &session)? {
        return Ok(rejected(Rejection::Settled {}));
    }
    if crate::discard::discard(tx, id)? {
        crate::layout::unbind_agent(tx, id)?;
        fx.discarded.push(id);
        return Ok(ActResult::Done {
            created: Some(Created::Discarded {}),
            draft_rev: None,
        });
    }
    // A rewind putting its files back records itself once they are.
    if crate::rewind::stepping(tx, &session)? {
        return Ok(rejected(Rejection::WorktreeBusy {}));
    }
    let (current, running) = match quiet(tx, st, &session, live, resuming)? {
        Ok(found) => found,
        Err(reason) => return Ok(rejected(reason)),
    };
    let running = running.then_some(current.as_deref()).flatten();
    disposition::settle(tx, &session, action_id, now)?;
    fx.schedule = true;
    crate::layout::unbind_agent(tx, id)?;
    if let Some(run) = running {
        match stop::request(tx, &session, run, now) {
            Ok(stop::Requested::Accepted | stop::Requested::Again { completed: false }) => {
                fx.stop = Some((session, run.to_owned()));
            }
            Ok(stop::Requested::Again { completed: true } | stop::Requested::Ended) => {}
            Err(e) => return Ok(internal(e)),
        }
    } else if let Some(run) = &current {
        // Its run ended for a restart that a settled session doesn't
        // take, and that a later restore mustn't either.
        stop::take_restart(tx, &session, run)?;
    }
    Ok(done())
}

/// Why `session` takes no prompt now, if it doesn't: it is settled, or a
/// run of it is being stopped, which a prompt would only wait behind.
fn fenced(tx: &Connection, session: &str) -> rusqlite::Result<Option<Rejection>> {
    Ok(if disposition::is_settled(tx, session)? {
        Some(Rejection::Settled {})
    } else if stop::pending(tx, session)?.is_some() {
        Some(Rejection::StopPending {})
    } else {
        None
    })
}

/// The text and attachments of the prompt the `Send` action `prompt`
/// queued, if it is still queued: else `AlreadyResolved` if it went to the
/// agent, `NotFound` if it is gone.
fn queued_text(
    tx: &Connection,
    session: &str,
    prompt: ActionId,
) -> rusqlite::Result<Result<(String, Vec<Attachment>), Rejection>> {
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT status, text, attachments FROM prompts \
             WHERE session_id = ?1 AND action_id = ?2",
            [session, &prompt.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(match row {
        Some((status, text, attachments)) if status == "queued" => {
            Ok((text, attach::from_json(&attachments)))
        }
        Some(_) => Err(Rejection::AlreadyResolved {}),
        None => Err(Rejection::NotFound {}),
    })
}

/// Takes a queued prompt off the queue.
fn unqueue(tx: &Connection, session: &str, prompt: ActionId) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM prompts WHERE session_id = ?1 AND action_id = ?2 AND status = 'queued'",
        [session, &prompt.to_string()],
    )
    .map(drop)
}

/// Moves the session's queued `prompt` next to the queued prompt `to`
/// names, both known to be queued. The queued prompts keep their `seq`s,
/// which order the queue, handed out again in the new order.
fn move_queued(
    tx: &Connection,
    session: &str,
    prompt: ActionId,
    to: QueuePlace,
) -> rusqlite::Result<()> {
    let rows: Vec<(i64, String)> = tx
        .prepare_cached(
            "SELECT seq, action_id FROM prompts \
             WHERE session_id = ?1 AND status = 'queued' ORDER BY seq",
        )?
        .query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let (moved, (anchor, after)) = (
        prompt.to_string(),
        match to {
            QueuePlace::Before(a) => (a.to_string(), false),
            QueuePlace::After(a) => (a.to_string(), true),
        },
    );
    let mut order: Vec<&str> = rows
        .iter()
        .map(|(_, a)| a.as_str())
        .filter(|a| *a != moved)
        .collect();
    let at = order
        .iter()
        .position(|a| *a == anchor)
        .map_or(order.len(), |i| i + usize::from(after));
    order.insert(at, &moved);
    let moved: Vec<(i64, &str)> = rows
        .iter()
        .zip(&order)
        .filter(|((_, was), now)| was != *now)
        .map(|((seq, _), now)| (*seq, *now))
        .collect();
    // `seq` is the primary key: each row that moves steps aside, below all
    // of them, before taking its new one.
    let below: i64 = tx.query_row("SELECT min(seq) - 1 FROM prompts", [], |r| r.get(0))?;
    let mut set = tx.prepare_cached("UPDATE prompts SET seq = ?1 WHERE action_id = ?2")?;
    for (i, (_, action)) in moved.iter().enumerate() {
        set.execute(params![below - i as i64, action])?;
    }
    for (seq, action) in &moved {
        set.execute(params![seq, action])?;
    }
    Ok(())
}

/// Restores settled `session` once its stop has completed.
fn restore(tx: &Connection, session: &str) -> rusqlite::Result<ActResult> {
    if stop::pending(tx, session)?.is_some() {
        return Ok(rejected(Rejection::StopPending {}));
    }
    disposition::restore(tx, session)?;
    Ok(done())
}

/// Approve, Deny or Answer `request`.
#[allow(clippy::too_many_arguments)]
fn answer(
    tx: &Connection,
    st: &State,
    action_id: ActionId,
    action: &Action,
    session: &str,
    request: &RequestId,
    live: &LiveState,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    let intent = IntentId::approve(session, &request.run.to_string(), &request.provider);
    let Some(open) = live.open_requests.iter().find(|r| r.id == *request) else {
        let latest = match live.run {
            RunState::Running { run } => Some((run, true)),
            RunState::Ended { run, .. } => Some((run, false)),
            RunState::NotStarted {} => None,
        };
        return Ok(rejected(match latest {
            Some((run, _)) if request.run < run => Rejection::Expired {},
            Some((run, false)) if request.run == run => Rejection::Expired {},
            Some((run, true)) if request.run == run && outbox::get(tx, &intent)?.is_some() => {
                Rejection::AlreadyResolved {}
            }
            _ => Rejection::NotFound {},
        }));
    };
    let driver = match driver_of(tx, session)? {
        Ok(driver) => driver,
        Err(reason) => return Ok(rejected(reason)),
    };
    let reply = match (action, &open.req) {
        (Action::Deny { .. }, Request::Unsupported { .. }) => Reply::Refuse,
        (_, Request::Unsupported { .. }) => {
            return Ok(rejected(Rejection::UnsupportedRequest {}));
        }
        (Action::Deny { message, .. }, _) => Reply::Deny {
            message: message.as_deref(),
        },
        _ if unsupported(live) => return Ok(rejected(Rejection::UnsupportedRequest {})),
        (Action::Approve { .. }, Request::Approval { input, .. }) => Reply::Approve { input },
        (
            Action::ApproveAlways { .. },
            Request::Approval {
                input,
                always: Some(offer),
                ..
            },
        ) => Reply::ApproveAlways { input, offer },
        (Action::Answer { answers, .. }, Request::Question { questions }) => {
            Reply::Answer { questions, answers }
        }
        _ => return Ok(rejected(Rejection::NotFound {})),
    };
    let Some(payload) = driver.reply(&request.provider, &open.req, reply) else {
        return Ok(rejected(Rejection::NotFound {}));
    };
    let run = match writable(tx, st, session, request.run)? {
        Writable::Yes(run) => run,
        Writable::Gone => return Ok(rejected(Rejection::Expired {})),
        Writable::NotNow => return Ok(rejected(Rejection::RunUnavailable {})),
    };
    // One answer per request: another action may have answered it first.
    match outbox::enqueue_action(
        tx,
        &intent,
        session,
        &run,
        "control",
        &payload,
        Some(action_id),
        now_ms(),
    ) {
        Ok(_) => {
            // The agent leaves plan mode with the plan approved: the
            // choice of it is spent, and a later run starts without it.
            if let (
                Action::Approve { .. } | Action::ApproveAlways { .. },
                Request::Approval { tool, .. },
            ) = (action, &open.req)
                && driver.ends_plan(tool)
            {
                // Only a plan choice the run was given: one made since is
                // for the next turn.
                tx.execute(
                    "UPDATE sessions SET mode = NULL, mode_action = NULL \
                     WHERE session_id = ?1 AND mode = ?2 AND EXISTS (SELECT 1 FROM outbox o \
                     WHERE o.intent_id = 'mode:' || sessions.session_id || ':' \
                     || sessions.current_run || ':' || sessions.mode_action)",
                    params![session, chasm_model::AgentMode::Plan.as_str()],
                )?;
            }
            fx.kick = Some((session.to_owned(), run));
            Ok(done())
        }
        Err(EnqueueError::Conflict(_)) => Ok(rejected(Rejection::AlreadyResolved {})),
        Err(EnqueueError::Sqlite(e)) => Err(e),
        Err(e @ EnqueueError::TooLarge(_)) => Ok(internal(e)),
    }
}

/// Commits a control write of this action's to `run`.
fn write(
    tx: &Connection,
    intent: &str,
    session: &str,
    run: &str,
    payload: &[u8],
    action_id: ActionId,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    match outbox::enqueue_action(
        tx,
        intent,
        session,
        run,
        "control",
        payload,
        Some(action_id),
        now_ms(),
    ) {
        Ok(_) => {
            fx.kick = Some((session.to_owned(), run.to_owned()));
            Ok(done())
        }
        Err(EnqueueError::Conflict(e)) => Ok(internal(e)),
        Err(EnqueueError::Sqlite(e)) => Err(e),
        Err(e @ EnqueueError::TooLarge(_)) => Ok(internal(e)),
    }
}

fn set_draft(
    tx: &Connection,
    session: &str,
    rev: DraftRev,
    text: &str,
    attachments: &[Attachment],
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO drafts (session_id, rev, text, attachments) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (session_id) DO UPDATE SET rev = excluded.rev, text = excluded.text, \
         attachments = excluded.attachments",
        params![session, rev.0 as i64, text, attach::to_json(attachments)],
    )
    .map(drop)
}

/// The session's stashed drafts, newest first.
fn stash(db: &Connection, session: &str) -> rusqlite::Result<Vec<StashedDraft>> {
    let mut stmt = db.prepare_cached(
        "SELECT stash_id, text, attachments, stashed_at FROM draft_stash \
         WHERE session_id = ?1 ORDER BY seq DESC",
    )?;
    stmt.query_map([session], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get(1)?,
            r.get::<_, String>(2)?,
            r.get(3)?,
        ))
    })?
    .filter_map(|row| match row {
        Ok((id, text, attachments, stashed_ms)) => Some(Ok(StashedDraft {
            id: id.parse().ok()?,
            text,
            attachments: attach::from_json(&attachments),
            stashed_ms,
        })),
        Err(e) => Some(Err(e)),
    })
    .collect()
}

/// Sets `text` and `attachments` aside as the session's newest stashed
/// draft, named `id`.
fn push_stash(
    tx: &Connection,
    session: &str,
    id: ActionId,
    text: &str,
    attachments: &[Attachment],
    now: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id.to_string(),
            session,
            text,
            attach::to_json(attachments),
            now
        ],
    )
    .map(drop)
}

/// The text and attachments of the session's stashed draft `id`, if it is
/// there.
fn stashed(
    tx: &Connection,
    session: &str,
    id: ActionId,
) -> rusqlite::Result<Option<(String, Vec<Attachment>)>> {
    tx.query_row(
        "SELECT text, attachments FROM draft_stash WHERE session_id = ?1 AND stash_id = ?2",
        [session, &id.to_string()],
        |r| Ok((r.get(0)?, attach::from_json(&r.get::<_, String>(1)?))),
    )
    .optional()
}

/// Deletes the session's stashed draft `id`; whether it was there.
fn drop_stash(tx: &Connection, session: &str, id: ActionId) -> rusqlite::Result<bool> {
    tx.execute(
        "DELETE FROM draft_stash WHERE session_id = ?1 AND stash_id = ?2",
        [session, &id.to_string()],
    )
    .map(|n| n > 0)
}

/// Puts `text` and `attachments` into the session's draft, above what it
/// holds, as a new revision.
pub(crate) fn draft_prepend(
    tx: &Connection,
    session: &str,
    text: &str,
    attachments: &[Attachment],
) -> rusqlite::Result<()> {
    let current = draft(tx, session)?.unwrap_or(empty_draft());
    let text = match current.text.trim() {
        "" => text.to_owned(),
        _ => format!("{text}\n\n{}", current.text),
    };
    let mut all = attachments.to_vec();
    all.extend(current.attachments);
    set_draft(tx, session, DraftRev(current.rev.0 + 1), &text, &all)
}

/// Takes `text` and `attachments`, which [`draft_prepend`] put into the
/// session's draft, back out of it, as a new revision, if the draft still
/// starts with them as they were put there.
pub(crate) fn draft_unprepend(
    tx: &Connection,
    session: &str,
    text: &str,
    attachments: &[Attachment],
) -> rusqlite::Result<()> {
    let Some(current) = draft(tx, session)? else {
        return Ok(());
    };
    let rest = match current.text.strip_prefix(text) {
        Some("") => "",
        Some(rest) => match rest.strip_prefix("\n\n") {
            Some(rest) => rest,
            None => return Ok(()),
        },
        None => return Ok(()),
    };
    if !current.attachments.starts_with(attachments) {
        return Ok(());
    }
    let left = &current.attachments[attachments.len()..];
    set_draft(tx, session, DraftRev(current.rev.0 + 1), rest, left)
}

/// Queues a prompt to `session`; `from` is who sent it, if the user
/// didn't. Only the user's own prompts are kept for the composer to
/// recall. Sent while the session's current run has ended, or
/// is being stopped for idling, it marks that run to be resumed from,
/// durably with the prompt.
#[allow(clippy::too_many_arguments)]
pub(crate) fn queue(
    tx: &Connection,
    action_id: ActionId,
    session: &str,
    text: &str,
    attachments: &[Attachment],
    mode: SendMode,
    from: Option<PromptSource>,
    now: i64,
) -> rusqlite::Result<()> {
    let resume_from = resume_mark(tx, session)?;
    tx.execute(
        "INSERT INTO prompts \
         (action_id, session_id, text, attachments, mode, status, queued_at, resume_from, \
          source) \
         VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8)",
        params![
            action_id.to_string(),
            session,
            text,
            attach::to_json(attachments),
            mode_str(mode),
            now,
            resume_from,
            from.as_ref().map(crate::prompts::source_text),
        ],
    )?;
    match from {
        Some(_) => Ok(()),
        None => crate::prompts::remember(tx, session, text),
    }
}

/// Queues a prompt chasm itself sends to `session`, as `Action::Send`
/// would queue the user's: refused for a session that is settled or being
/// stopped, whose harness can't run, or when the prompt is too long to
/// write. One sent while the session's run has ended resumes it. The
/// caller pokes the scheduler once its transaction commits.
#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_system_prompt(
    tx: &Connection,
    config: &chasm_config::Config,
    paths: &chasm_core::channel::ChannelPaths,
    session: SessionId,
    action_id: ActionId,
    text: &str,
    source: &PromptSource,
    live: &LiveState,
    now: i64,
) -> rusqlite::Result<Result<(), Rejection>> {
    let id = session.to_string();
    if let Some(reason) = fenced(tx, &id)? {
        return Ok(Err(reason));
    }
    let driver = match driver_of(tx, &id)? {
        Ok(driver) => driver,
        Err(reason) => return Ok(Err(reason)),
    };
    if !matches!(live.run, RunState::Running { .. })
        && let Err(reason) = startable_now(tx, config, &id)?
    {
        return Ok(Err(reason));
    }
    let content = attach::content(paths, text, &[]);
    let env = crate::profile::of_session(tx, config, &id)
        .map(|p| p.harness_env())
        .unwrap_or_default();
    if !crate::harness::prompt_fits(driver, action_id, &content, MAX_WRITE, &env) {
        return Ok(Err(Rejection::BadAttachment {
            reason: format!("the prompt is over the {MAX_WRITE}-byte limit"),
        }));
    }
    queue(
        tx,
        action_id,
        &id,
        text,
        &[],
        SendMode::Queue,
        Some(source.clone()),
        now,
    )?;
    Ok(Ok(()))
}

/// The run a prompt sent to `session` now asks to be resumed from: its
/// current run, if it has ended or is being stopped for idling.
fn resume_mark(tx: &Connection, session: &str) -> rusqlite::Result<Option<String>> {
    let current = session_row(tx, session)?.and_then(|(_, run)| run);
    Ok(match current {
        Some(run)
            if seal::ended(tx, session, &run)?.is_some()
                || stop::is_idle_stop(tx, session, &run)? =>
        {
            Some(run)
        }
        _ => None,
    })
}

/// Runs a connection's actions in order, each to its `Ack`.
pub struct Worker {
    tx: Sender<(ActionId, Action)>,
}

impl Worker {
    pub fn spawn(shared: Weak<Shared>, conn: Arc<Conn>) -> Self {
        let (tx, rx) = mpsc::channel::<(ActionId, Action)>();
        thread::spawn(move || {
            for (action_id, action) in rx {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                act(&shared, &conn, action_id, &action);
            }
        });
        Self { tx }
    }

    pub fn send(&self, action_id: ActionId, action: Action) {
        let _ = self.tx.send((action_id, action));
    }
}

fn act(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    if crate::worktree::handles(action) {
        return crate::worktree::act(shared, conn, action_id, action);
    }
    if crate::aside::handles(action) {
        return crate::aside::act(shared, conn, action_id, action);
    }
    if let Action::DeleteHistory { .. } = action {
        return crate::history_delete::act(shared, conn, action_id, action);
    }
    if let Action::OpenProject { path } = action {
        return open_project(shared, conn, action_id, path);
    }
    if let Action::DismissRunaway { pid, start_us } = action {
        return dismiss_runaway(shared, conn, action_id, *pid, *start_us);
    }
    if let Action::StopProcesses { .. } = action {
        return crate::removal::stop_processes(shared, conn, action_id, action);
    }
    if let Action::StopJob { .. } = action {
        return act_detached(shared, conn, action_id, action, crate::stop_job::stop);
    }
    if let Action::SetDefaultMode { .. } = action {
        return act_detached(
            shared,
            conn,
            action_id,
            action,
            crate::config::set_default_mode,
        );
    }
    let (result, fx) = execute(shared, action_id, action);
    // A pane closed, or a popup replaced, closes terminals: a replaced
    // popup's row goes before its replacement's, so a worktree never
    // shows two.
    let replaced = matches!(action, Action::EnsurePopup { .. })
        && fx
            .terminals
            .iter()
            .any(|e| matches!(e, terminal::Effect::Close { .. }));
    if closes_panes(action, &result) || replaced {
        shared.publish(GlobalMsg::ClosedTerminals);
    }
    // The terminal's row goes out before the states its effect gives its
    // run, and both before the `Ack`. A replay reads the rows again too:
    // a pane or tab closed names no terminal, so every row is checked.
    if let Some(terminal) = terminal_changed(action, &result) {
        shared.publish(GlobalMsg::Terminal(terminal));
    }
    for effect in fx.terminals {
        terminal::apply(shared, effect);
    }
    // Before the layout that no longer shows them, and the `Ack`; a
    // replay checks every row again, as its first may still be on its way.
    let discards = closes_panes(action, &result)
        || matches!(action, Action::Settle { .. } | Action::DiscardUntouched {});
    crate::discard::forget(shared, &fx.discarded, discards);
    if let Some((session, run)) = &fx.kick {
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.clone(), run.clone()));
    }
    // The row shows the stop with the disposition, once the `Ack` reaches
    // the global actor.
    if let Some((session, run)) = fx.stop {
        shared.engine().control_changed(&session);
        shared.wake_stop(stop::Wake::Run((session, run)));
    }
    let session = target(action).map(|s| s.to_string());
    if let (Some((rewind, files)), Some(session)) = (fx.rewound, &session) {
        crate::rewind::applied(shared, session, rewind, files);
    }
    if let (Some(undone), Some(session)) = (fx.undone, &session) {
        crate::rewind::undone(shared, session, undone);
    }
    if fx.poke
        && let Some(session) = &session
    {
        shared.poke(session);
    }
    // A replayed result goes the same way, in case the first is still on
    // its way.
    if let ActResult::Done {
        created:
            Some(
                Created::Session { session }
                | Created::Placed {
                    resource: Placed::Agent { session },
                    ..
                },
            ),
        ..
    } = &result
    {
        shared.publish(GlobalMsg::Session(*session));
    }
    if let (
        Action::SetHarness { session, .. }
        | Action::SetApprovals { session, .. }
        | Action::SetModel { session, .. }
        | Action::SetMode { session, .. }
        | Action::SetEffort { session, .. }
        | Action::Approve { session, .. }
        | Action::ApproveAlways { session, .. },
        ActResult::Done { .. },
    ) = (action, &result)
    {
        shared.publish(GlobalMsg::Session(*session));
    }
    if fx.projects {
        shared.publish(GlobalMsg::Projects);
    }
    if fx.schedule {
        shared.wake_schedule();
        // Its live snapshot lists the session's heartbeats, and a handover
        // moves them to the new session.
        if let Some(session) = &session {
            shared.engine().control_changed(session);
        }
        if let Action::HandOver {
            session: source, ..
        } = &action
        {
            shared.engine().control_changed(&source.to_string());
        }
        if let ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } = &result
        {
            shared.engine().control_changed(&session.to_string());
        }
    }
    // Republished whatever the result, ahead of the Ack: a replay's first
    // publication may still be on its way, and a conflict reports a
    // revision another worker may not have published yet. The actor
    // publishes what is stored now.
    if matches!(
        action,
        Action::SetUiState { .. }
            | Action::Layout(_)
            | Action::CloseTerminal { .. }
            | Action::NewSession { .. }
            | Action::ForkSession { .. }
            | Action::HandOver { .. }
            | Action::CreateShell { .. }
            | Action::Settle { .. }
            | Action::DiscardUntouched {}
    ) {
        shared.publish(GlobalMsg::Workspace);
    }
    let (done, queued) = mpsc::channel();
    let ack = Ack {
        conn: conn.clone(),
        msg: ServerMsg::Ack {
            action_id,
            result: result.clone(),
        },
        done,
        // Read again whatever the result, as a replay's first may still be
        // on its way.
        disposition: match action {
            Action::Snooze { session, .. }
            | Action::Wake { session }
            | Action::UndoSnooze { session, .. }
            | Action::Settle { session }
            | Action::UndoSettle { session, .. }
            | Action::Restore { session }
            | Action::RenameSession { session, .. } => Some(*session),
            _ => None,
        },
    };
    if let Some(session) = session.filter(|s| shared.engine().exists(s)) {
        shared.engine().acked(&session, ack);
        return wait(&queued);
    }
    shared.publish(GlobalMsg::Ack(ack));
    wait(&queued);
}

/// Asks `session`'s agent to stop its background task `task` of run
/// `run`, as `StopTask` does, for a job the user stopped.
pub(crate) fn stop_task(
    shared: &Shared,
    session: SessionId,
    run: chasm_model::RunSeq,
    task: chasm_model::TaskId,
) -> ActResult {
    let action = Action::StopTask { session, run, task };
    let (result, fx) = execute(shared, ActionId(ulid::Ulid::generate()), &action);
    if let Some((session, run)) = &fx.kick {
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.clone(), run.clone()));
    }
    result
}

/// Answers `action` on a thread of its own with what `work` decides, for
/// an action that waits, so the connection's other actions don't. A
/// replay gets the stored receipt, or waits for the run it repeats; the
/// receipt and the runs are looked at under one lock, so an action runs
/// once.
pub(crate) fn act_detached(
    shared: &Arc<Shared>,
    conn: &Arc<Conn>,
    action_id: ActionId,
    action: &Action,
    work: fn(&Arc<Shared>, ActionId, &Action) -> Result<(), Rejection>,
) {
    type Slot = Arc<(std::sync::Mutex<Option<ActResult>>, std::sync::Condvar)>;
    static RUNNING: std::sync::Mutex<Vec<(ActionId, Vec<u8>, Slot)>> =
        std::sync::Mutex::new(Vec::new());
    let ack = move |conn: &Conn, result| {
        conn.push_global(ServerMsg::Ack { action_id, result });
    };
    let hash = hash(action);
    let (shared, conn, action) = (shared.clone(), conn.clone(), action.clone());
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, ran, slot)) = running.iter().find(|(id, ..)| *id == action_id) {
        if *ran != hash {
            return ack(&conn, rejected(Rejection::PayloadMismatch {}));
        }
        let slot = slot.clone();
        drop(running);
        thread::spawn(move || {
            let (result, done) = &*slot;
            let result = done
                .wait_while(result.lock().unwrap_or_else(|e| e.into_inner()), |r| {
                    r.is_none()
                })
                .unwrap_or_else(|e| e.into_inner());
            ack(&conn, result.clone().expect("set"));
        });
        return;
    }
    match receipt(&shared.db(), action_id, &hash) {
        Ok(Some(result)) => return ack(&conn, result),
        Ok(None) => {}
        Err(e) => return ack(&conn, internal(e)),
    }
    let slot: Slot = Default::default();
    running.push((action_id, hash.clone(), slot.clone()));
    drop(running);
    thread::spawn(move || {
        let worked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            work(&shared, action_id, &action)
        }));
        let result = match worked {
            Ok(Ok(())) => ActResult::Done {
                created: None,
                draft_rev: None,
            },
            Ok(Err(reason)) => rejected(reason),
            Err(_) => internal("the action panicked".to_string()),
        };
        let stored = shared.with_db(|db| store_receipt(db, action_id, &hash, &result));
        if let Err(e) = stored {
            eprintln!("chasmd: cannot store the receipt of {action_id}: {e}");
        }
        let (cell, done) = &*slot;
        *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
        done.notify_all();
        // After the receipt is stored, so a replay finds one or the other.
        (RUNNING.lock().unwrap_or_else(|e| e.into_inner())).retain(|(id, ..)| *id != action_id);
        ack(&conn, result);
    });
}

/// Registers the repository holding `path` through the catalog, whose
/// rows reach the global actor ahead of the `Ack` queued behind them. No
/// receipt is kept: registering again finds the same project.
/// Acknowledged once the connection has the snapshot that shows the job
/// dismissed.
fn dismiss_runaway(
    shared: &Arc<Shared>,
    conn: &Arc<Conn>,
    action_id: ActionId,
    pid: i32,
    start_us: u64,
) {
    shared.jobs(crate::jobs::JobsMsg::Dismiss { pid, start_us });
    let result = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    conn.push_global(ServerMsg::Ack { action_id, result });
}

fn open_project(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, path: &str) {
    let result = match crate::worktree::refresh(shared, Path::new(path)) {
        Some(Ok((row, _))) => ActResult::Done {
            created: Some(Created::Project {
                project: row.id,
                root: row.root,
            }),
            draft_rev: None,
        },
        Some(Err(message)) => rejected(Rejection::NotARepository {
            path: path.to_owned(),
            message,
        }),
        None => rejected(Rejection::Internal {
            message: "the project catalog didn't answer in time".into(),
        }),
    };
    let (done, queued) = mpsc::channel();
    shared.publish(GlobalMsg::Ack(Ack {
        conn: conn.clone(),
        msg: ServerMsg::Ack { action_id, result },
        done,
        disposition: None,
    }));
    wait(&queued);
}

/// The terminal whose row a terminal action's result may have changed.
fn terminal_changed(action: &Action, result: &ActResult) -> Option<TerminalId> {
    match (action, result) {
        (
            Action::CreateShell { .. }
            | Action::EnsurePopup { .. }
            | Action::RunPopup { .. }
            | Action::ReopenTerminal { .. },
            ActResult::Done {
                created: Some(Created::Terminal { terminal }),
                ..
            },
        )
        | (Action::CloseTerminal { terminal }, ActResult::Done { .. })
        | (
            Action::Layout(_),
            ActResult::Done {
                created:
                    Some(Created::Placed {
                        resource: Placed::Terminal { terminal, .. },
                        ..
                    }),
                ..
            },
        ) => Some(*terminal),
        _ => None,
    }
}

/// Whether the action closed panes, and so the terminals they showed.
fn closes_panes(action: &Action, result: &ActResult) -> bool {
    matches!(
        (action, result),
        (
            Action::Layout(LayoutAction::ClosePane { .. } | LayoutAction::CloseTab { .. }),
            ActResult::Done { .. }
        )
    )
}

/// Waits for an `Ack` to be queued, so the next action's goes after it.
/// An actor that stopped first drops it.
fn wait(queued: &Receiver<()>) {
    let _ = queued.recv();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fork takes the choices of whichever session of its harness last
    /// ran the session it forks, settled or not.
    #[test]
    fn a_forks_owner_is_its_harnesss_latest_session_even_settled() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let session = |harness, at| {
            let id = SessionId(ulid::Ulid::generate());
            insert_session(&db, id, "default", "/", harness, false, at).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO provider_sessions (provider_session_id, session_id) \
                 VALUES ('n', ?1)",
                [id.to_string()],
            )
            .unwrap();
            id
        };
        let pi = session(Harness::Pi, 1);
        db.execute(
            "INSERT INTO dispositions \
               (session_id, generation, kind, since_ms, until_ms, baseline, action_id) \
             VALUES (?1, 1, 'settled', 0, NULL, NULL, 'a')",
            [pi.to_string()],
        )
        .unwrap();
        assert_eq!(
            owner_of_provider_session(&db, Harness::Pi, "n").unwrap(),
            None
        );
        assert_eq!(fork_owner(&db, Harness::Pi, "n").unwrap(), Some(pi));
        assert_eq!(fork_owner(&db, Harness::Agy, "n").unwrap(), None);
    }

    /// The conversation a rewind went back from isn't the session's any
    /// more, while the rewind stands; the one it goes on in is.
    #[test]
    fn a_conversation_rewound_from_has_no_owner_until_undone() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let session = SessionId(ulid::Ulid::generate());
        insert_session(&db, session, "default", "/", Harness::Claude, false, 0).unwrap();
        for native in ["before", "after"] {
            db.execute(
                "INSERT INTO provider_sessions (provider_session_id, session_id) \
                 VALUES (?1, ?2)",
                params![native, session.to_string()],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
             cut_run, cut_seq, after_run, provider, files, created_at) \
             VALUES ('r', ?1, 'p', 'text', '1', 0, '1', 'before', '{\"Kept\":{}}', 0)",
            [session.to_string()],
        )
        .unwrap();
        let owner = |native| owner_of_provider_session(&db, Harness::Claude, native).unwrap();
        assert_eq!(owner("before"), None);
        assert_eq!(owner("after"), Some(session));
        db.execute("DELETE FROM session_rewinds", []).unwrap();
        assert_eq!(owner("before"), Some(session));
    }

    #[test]
    fn a_resent_prompt_keeps_the_agent_that_sent_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let (session, sender) = (
            SessionId(ulid::Ulid::generate()),
            SessionId(ulid::Ulid::generate()),
        );
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES (?1, 'p', '/', '1', 0)",
            [session.to_string()],
        )
        .unwrap();
        let first = ActionId(ulid::Ulid::generate());
        queue(
            &db,
            first,
            &session.to_string(),
            "hi",
            &[],
            SendMode::Queue,
            Some(PromptSource::Agent { session: sender }),
            0,
        )
        .unwrap();
        let intent = format!("dispatch:{session}:1:{first}");
        crate::outbox::enqueue(&db, &intent, &session.to_string(), "1", "user", b"x", 0).unwrap();
        db.execute_batch(&format!(
            "UPDATE outbox SET status = 'uncertain'; \
             UPDATE prompts SET status = 'dispatched', run = '1', intent_id = '{intent}';"
        ))
        .unwrap();
        let resend = ActionId(ulid::Ulid::generate());
        let result = decide(
            &db,
            &State::default(),
            resend,
            &Action::Resend {
                session,
                intent_id: intent,
            },
            None,
            Prepared::default(),
            &mut Effects::default(),
        )
        .unwrap();
        assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
        let from: Option<String> = db
            .query_row(
                "SELECT source FROM prompts WHERE action_id = ?1",
                [resend.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            from.as_deref().and_then(crate::prompts::source),
            Some(PromptSource::Agent { session: sender })
        );
        let remembered: i64 = db
            .query_row("SELECT count(*) FROM prompt_history", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remembered, 0, "not the user's own prompt");
    }

    #[test]
    fn a_fork_prepared_before_its_directory_was_removed_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let source = SessionId(ulid::Ulid::generate());
        // A removal that finished after the fork was prepared took its
        // directory, and its row: no fence is up.
        let gone = dir.path().join("worktree").to_string_lossy().into_owned();
        let chat = (
            Action::ForkSession {
                session: source,
                at: chasm_model::ItemId::message_block(chasm_model::RunSeq(1), "m", 0),
            },
            Prepared {
                fork: Some(crate::fork::Fork {
                    cwd: gone.clone(),
                    profile: Profile::implicit(),
                    harness: Harness::Claude,
                    ask_approvals: false,
                    provider: "p".into(),
                    resume_at: "m".into(),
                    items: Vec::new(),
                }),
                ..Prepared::default()
            },
        );
        // History's Fork.
        let history = (
            Action::NewSession {
                harness: Harness::Claude,
                cwd: gone.clone(),
                project: None,
                resume: Some("p".into()),
                fork: true,
                ask_approvals: false,
            },
            Prepared {
                fork_tip: Some(crate::fork::Past {
                    resume_at: "m".into(),
                    model: None,
                    mode: None,
                }),
                ..Prepared::default()
            },
        );
        for (action, prepared) in [chat, history] {
            let prepared = Prepared {
                allocated: Some(Ok((
                    SessionId(ulid::Ulid::generate()),
                    gone.clone(),
                    "default".to_owned(),
                ))),
                ..prepared
            };
            let result = decide(
                &db,
                &State::default(),
                ActionId(ulid::Ulid::generate()),
                &action,
                None,
                prepared,
                &mut Effects::default(),
            )
            .unwrap();
            assert_eq!(
                result,
                rejected(Rejection::CannotFork {
                    reason: format!("{gone} is gone")
                }),
                "{action:?}"
            );
        }
        let sessions: i64 = db
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sessions, 0);
    }

    /// A fresh session starts in its harness's configured mode: for a
    /// harness launched to ask or not, bypassing permissions is not asking
    /// and any other mode asks, but asking, asked for, overrides a default
    /// that bypasses them. Without a default it is as asked.
    #[test]
    fn a_fresh_session_starts_in_its_harness_s_default_mode() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let start = |harness, ask, default| {
            let id = SessionId(ulid::Ulid::generate());
            insert_session(&db, id, "default", "/", harness, ask, 0).unwrap();
            start_mode(&db, id, harness, ask, default).unwrap();
            let (mode, asks): (Option<String>, bool) = db
                .query_row(
                    "SELECT mode, ask_approvals FROM sessions WHERE session_id = ?1",
                    [id.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(asks, starts_asking(harness, ask, default));
            (mode, asks)
        };
        let s = |m: &str| Some(m.to_owned());
        use AgentMode::{Bypass, Default, Plan};
        assert_eq!(start(Harness::Claude, false, None), (None, false));
        assert_eq!(
            start(Harness::Claude, false, Some(Bypass)),
            (s("bypassPermissions"), false)
        );
        assert_eq!(start(Harness::Codex, false, None), (None, false));
        assert_eq!(start(Harness::Codex, false, Some(Default)), (None, true));
        assert_eq!(start(Harness::Codex, true, Some(Bypass)), (None, true));
        assert_eq!(start(Harness::Agy, false, Some(Plan)), (s("plan"), true));
        assert_eq!(
            start(Harness::Agy, false, Some(Bypass)),
            (s("bypassPermissions"), false)
        );
        assert_eq!(start(Harness::Agy, true, None), (None, true));
    }
}
