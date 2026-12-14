//! Actions: the commands clients send with `Act`.
//!
//! Each connection's actions run in order on a worker thread of their own
//! ([`Worker`]). An action is decided in one immediate transaction on
//! chasmd's database: the receipt is looked up first, so retrying an action
//! ID returns its stored result and reusing one with another payload is
//! rejected; then its preconditions are checked and its rows written, and
//! its result is stored as its receipt. A rejection stores nothing else:
//! what deciding it wrote is rolled back. Only `NotReady`, `DaemonFailed`,
//! `InProgress`, `StopPending` and internal failures are left unstored, so
//! they can be retried.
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
//! Snooze and archive actions change the session's [`crate::disposition`];
//! the global actor reads it again, with the session's stop, when their
//! `Ack` reaches it, behind the facts the session actor sends first.
//!
//! `Archive` is decided on the session actor's view of the session and the
//! prompts stored. Unless forced, it is refused while a turn runs, a
//! request is open, a prompt is queued or on its way, or a resume is
//! under way. The transaction archives the session, removes its pane
//! ([`crate::layout::unbind_agent`]) and records a stop of its current run
//! ([`crate::stop`]), which the worker acts on after the commit.
//! An archived session takes no prompt, snooze or pane, and no run of it
//! starts, until a `Restore` or `UndoArchive`, which wait for the stop to
//! complete and change nothing but its disposition. No session takes a
//! prompt while a run of it is being stopped.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::thread;

use chasm_model::PromptContent;
use chasm_model::{
    ActionId, AgentMode, Attachment, Harness, Item, LiveState, PromptSource, Request, RequestId,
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

mod attention;
mod composer;
mod project_close;
mod schedule;
mod session;

pub(crate) use attention::interrupt_payload;
use composer::*;
pub(crate) use composer::{
    Prompt, SystemPrompt, draft_prepend, draft_unprepend, queue, queue_system_prompt,
};

/// The longest name [`Action::RenameSession`] keeps, in characters.
const RENAMED_MAX: usize = 200;

/// A session's durable state beside its evidence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Control {
    pub speed: chasm_protocol::SpeedSelection,
    pub draft: Option<Draft>,
    /// Prompts not yet written, in the order they go out.
    pub queued: Vec<QueuedPrompt>,
    /// The texts of prompts in the outbox not written, oldest first: on
    /// their way, or needing the user to send them again.
    pub unwritten: Vec<String>,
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
    /// The session's current run (`sessions.current_run`): the run chasmd
    /// last launched for it, which may not have shown any evidence yet.
    pub current_run: Option<chasm_model::RunSeq>,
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

/// What a side chat is called, whatever its agent or first prompt says.
const SIDE_CHAT_TITLE: &str = "Side chat";

/// The title `session`, whose live state is `live`, shows; its own, if
/// its stored titles can't be read.
pub(crate) fn shown_title(db: &Connection, session: &str, live: &LiveState) -> Option<String> {
    let side_chat = db
        .query_row(
            "SELECT side_chat_of IS NOT NULL FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()
        .inspect_err(|e| eprintln!("chasmd: cannot read session {session}: {e}"))
        .unwrap_or_default()
        .unwrap_or(false);
    if side_chat {
        return Some(SIDE_CHAT_TITLE.to_owned());
    }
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
        |r| titles_at(r, 0),
    )
    .optional()
    .map(Option::unwrap_or_default)
}

/// [`Titles`] from `renamed`, `generated_title` and `title_claimed` of
/// `row`, from column `at` on.
fn titles_at(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Titles> {
    Ok(Titles {
        renamed: row.get(at)?,
        generated: row.get(at + 1)?,
        claimed: row.get(at + 2)?,
    })
}

fn speed_selection(
    db: &Connection,
    session: &str,
) -> rusqlite::Result<chasm_protocol::SpeedSelection> {
    Ok(db
        .query_row(
            "SELECT speed, confirmed_speeds FROM sessions WHERE session_id = ?1",
            [session],
            |r| {
                let json: String = r.get(1)?;
                Ok(chasm_protocol::SpeedSelection {
                    tier: r.get(0)?,
                    confirmed: serde_json::from_str(&json).unwrap_or_default(),
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

impl Control {
    pub fn draft(&self) -> Draft {
        self.draft.clone().unwrap_or(empty_draft())
    }
}

pub fn control(db: &Connection, session: &str) -> rusqlite::Result<Control> {
    let draft = draft(db, session)?.map(editable);
    let mut stmt = db.prepare_cached(
        "SELECT action_id, text, mode, queued_at, attachments FROM prompts \
         WHERE session_id = ?1 AND status = 'queued' ORDER BY seq",
    )?;
    let queued = stmt
        .query_map([session], |r| queued_at(r, 0))?
        .filter_map(Result::transpose)
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt =
        db.prepare_cached(&format!("{UNWRITTEN} AND o.session_id = ?1 ORDER BY o.seq"))?;
    let unwritten = stmt
        .query_map([session], |r| r.get(1))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Control {
        speed: speed_selection(db, session)?,
        draft,
        queued,
        unwritten,
        stash: stash(db, session)?,
        seen: seen(db, session)?,
        stopped: crate::stop::stopped_runs(db, session)?,
        resume_blocked: resume_blocked(db, session)?,
        heartbeats: crate::schedule::recent(db, session)?,
        resuming: resuming(db, session)?,
        current_run: current_run(db, session)?,
        titles: titles(db, session)?,
    })
}

/// The session and text of each prompt in the outbox not written.
const UNWRITTEN: &str = "SELECT o.session_id, p.text FROM outbox o \
     JOIN prompts p ON p.intent_id = o.intent_id \
     WHERE o.retired_by IS NULL AND o.status <> 'written'";

/// A queued prompt from `action_id`, `text`, `mode`, `queued_at` and
/// `attachments` of `row`, from column `at` on; none if its action ID
/// can't be read.
fn queued_at(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Option<QueuedPrompt>> {
    let action: String = row.get(at)?;
    let text = row.get(at + 1)?;
    let mode: String = row.get(at + 2)?;
    let queued_ms = row.get(at + 3)?;
    let attachments: String = row.get(at + 4)?;
    Ok(action.parse().ok().map(|action| QueuedPrompt {
        action,
        text,
        attachments: attach::from_json(&attachments),
        mode: parse_mode(&mode),
        queued_ms,
    }))
}

/// Every stored session's [`control`] as the Index reads it, each table
/// read once: without the stash and heartbeats, which only a session's own
/// topics show. Read in a transaction, they are of one state.
pub fn index_controls(db: &Connection) -> rusqlite::Result<HashMap<String, Control>> {
    let mut controls: HashMap<String, Control> = HashMap::new();
    let mut stmt = db.prepare(
        "SELECT session_id, renamed, generated_title, title_claimed, current_run FROM sessions",
    )?;
    for row in stmt.query_map([], |r| {
        let current_run: Option<String> = r.get(4)?;
        Ok((
            r.get::<_, String>(0)?,
            titles_at(r, 1)?,
            current_run.as_deref().and_then(crate::source::parse_run),
        ))
    })? {
        let (session, titles, current_run) = row?;
        controls.insert(
            session,
            Control {
                titles,
                current_run,
                ..Control::default()
            },
        );
    }
    // Rows of sessions no longer stored are left out.
    let mut each =
        |sql: &str,
         fold: &mut dyn FnMut(&mut Control, &rusqlite::Row<'_>) -> rusqlite::Result<()>|
         -> rusqlite::Result<()> {
            let mut stmt = db.prepare(sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(control) = controls.get_mut(&row.get::<_, String>(0)?) {
                    fold(control, row)?;
                }
            }
            Ok(())
        };
    each(
        "SELECT session_id, rev, text, attachments FROM drafts",
        &mut |c, r| {
            c.draft = Some(editable(draft_at(r, 1)?));
            Ok(())
        },
    )?;
    each(
        "SELECT session_id, action_id, text, mode, queued_at, attachments, resume_from \
         FROM prompts WHERE status = 'queued' ORDER BY seq",
        &mut |c, r| {
            c.queued.extend(queued_at(r, 1)?);
            let from: Option<String> = r.get(6)?;
            if let Some(run) = from.as_deref().and_then(crate::source::parse_run)
                && !c.resuming.contains(&run)
            {
                c.resuming.push(run);
            }
            Ok(())
        },
    )?;
    each(&format!("{UNWRITTEN} ORDER BY o.seq"), &mut |c, r| {
        c.unwritten.push(r.get(1)?);
        Ok(())
    })?;
    each(
        "SELECT session_id, run, turn FROM seen_marks",
        &mut |c, r| {
            c.seen = Some(turn_at(r, 1)?);
            Ok(())
        },
    )?;
    each(
        "SELECT session_id, run_id FROM stop_intents WHERE cleanup = 0",
        &mut |c, r| {
            c.stopped
                .extend(crate::source::parse_run(&r.get::<_, String>(1)?));
            Ok(())
        },
    )?;
    // As [`resume_blocked`] reads it: the latest attempt from the current
    // run wins.
    each(
        "SELECT a.session_id, a.new_run, a.detail FROM resume_attempts a JOIN sessions s \
         ON s.session_id = a.session_id AND s.current_run = a.from_run ORDER BY a.attempt_id",
        &mut |c, r| {
            let new_run: Option<String> = r.get(1)?;
            c.resume_blocked = new_run.is_none().then(|| r.get(2)).transpose()?;
            Ok(())
        },
    )?;
    Ok(controls)
}

/// The latest turn the user has seen of the session, if any.
pub fn seen(db: &Connection, session: &str) -> rusqlite::Result<Option<TurnId>> {
    db.query_row(
        "SELECT run, turn FROM seen_marks WHERE session_id = ?1",
        [session],
        |r| turn_at(r, 0),
    )
    .optional()
}

/// A [`TurnId`] from `run` and `turn` of `row`, from column `at` on.
fn turn_at(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<TurnId> {
    Ok(TurnId {
        run: chasm_model::RunSeq(row.get(at)?),
        n: row.get(at + 1)?,
    })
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

fn current_run(db: &Connection, session: &str) -> rusqlite::Result<Option<chasm_model::RunSeq>> {
    let run: Option<Option<String>> = db
        .query_row(
            "SELECT current_run FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    Ok(run.flatten().as_deref().and_then(crate::source::parse_run))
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
        |r| draft_at(r, 0),
    )
    .optional()
}

/// A [`Draft`] from `rev`, `text` and `attachments` of `row`, from column
/// `at` on.
fn draft_at(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Draft> {
    Ok(Draft {
        rev: DraftRev(row.get::<_, i64>(at)? as u64),
        text: row.get(at + 1)?,
        attachments: attach::from_json(&row.get::<_, String>(at + 2)?),
    })
}

/// `draft` as the composer takes it back ([`attach::editable`]); stored,
/// it stays as it was until the composer saves it.
fn editable(draft: Draft) -> Draft {
    let (text, attachments) = attach::editable(draft.text, draft.attachments);
    Draft {
        text,
        attachments,
        ..draft
    }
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

enum ActionTarget {
    Global,
    SessionLive(SessionId),
    SessionStored(SessionId),
}

impl ActionTarget {
    fn session(&self) -> Option<SessionId> {
        match self {
            Self::Global => None,
            Self::SessionLive(session) | Self::SessionStored(session) => Some(*session),
        }
    }
}

/// The session an action targets and whether deciding it reads the actor.
fn target(action: &Action) -> ActionTarget {
    match action {
        Action::Send { session, .. }
        | Action::Approve { session, .. }
        | Action::ApproveAlways { session, .. }
        | Action::Deny { session, .. }
        | Action::Answer { session, .. }
        | Action::Interrupt { session, .. }
        | Action::StopPrompt { session, .. }
        | Action::StopTask { session, .. }
        | Action::SetGoal { session, .. }
        | Action::MarkSeen { session, .. }
        | Action::MarkUnread { session }
        | Action::SendQueuedNow { session, .. }
        | Action::Snooze { session, .. }
        | Action::Archive { session, .. }
        | Action::StopAgent { session, .. }
        | Action::SetModel { session, .. }
        | Action::SetSpeed { session, .. }
        | Action::SetEffort { session, .. }
        | Action::Rewind { session, .. }
        | Action::DeleteSideChat { session } => ActionTarget::SessionLive(*session),
        Action::AddHeartbeat { session, .. }
        | Action::RemoveHeartbeat { session, .. }
        | Action::SetDraft { session, .. }
        | Action::StashDraft { session, .. }
        | Action::RestoreStashed { session, .. }
        | Action::DropStashed { session, .. }
        | Action::Resend { session, .. }
        | Action::Discard { session, .. }
        | Action::EditQueued { session, .. }
        | Action::RemoveQueued { session, .. }
        | Action::MoveQueued { session, .. }
        | Action::Wake { session }
        | Action::UndoSnooze { session, .. }
        | Action::UndoArchive { session, .. }
        | Action::Restore { session }
        | Action::RenameSession { session, .. }
        | Action::SetHarness { session, .. }
        | Action::SetApprovals { session, .. }
        | Action::SetMode { session, .. }
        | Action::UndoRewind { session, .. } => ActionTarget::SessionStored(*session),
        Action::NewSession { .. }
        | Action::ForkSession { .. }
        | Action::StartSideChat { .. }
        | Action::ReopenSideChat { .. }
        | Action::HandOver { .. }
        | Action::CreateWorktree { .. }
        | Action::RecreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. }
        | Action::UnlockWorktree { .. }
        | Action::RebaseWorktree { .. }
        | Action::MergeWorktree { .. }
        | Action::OpenProject { .. }
        | Action::CreateProject { .. }
        | Action::DismissRunaway { .. }
        | Action::StopProcesses { .. }
        | Action::StopJob { .. }
        | Action::SetUiState { .. }
        | Action::SetDisplayState { .. }
        | Action::KeepSidebarProjects { .. }
        | Action::MoveSidebarProject { .. }
        | Action::RemoveSidebarProject { .. }
        | Action::CloseProject { .. }
        | Action::SetActiveProfile { .. }
        | Action::MoveProjectProfile { .. }
        | Action::AssignPlaceProfile { .. }
        | Action::CreateShell { .. }
        | Action::EnsurePopup { .. }
        | Action::EnsureGlobalPopup { .. }
        | Action::RunPopup { .. }
        | Action::CloseTerminal { .. }
        | Action::ReopenTerminal { .. }
        | Action::DiscardUntouched {}
        | Action::DeleteHistory { .. }
        | Action::SetDefaultMode { .. }
        | Action::SetConfig { .. }
        | Action::RecheckHarnesses {}
        | Action::Layout(_) => ActionTarget::Global,
    }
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
    /// Runs whose stop was recorded and hasn't completed.
    stops: Vec<(String, String)>,
    /// A side chat whose first prompt was queued: the scheduler looks at it.
    side_chat: Option<SessionId>,
    /// Side chats whose disposition changed with the action's session's.
    dispositions: Vec<SessionId>,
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

/// Whether `result` is left unstored as a receipt, so sending the action
/// again decides it anew.
fn retryable(result: &ActResult) -> bool {
    matches!(
        result,
        ActResult::Rejected {
            reason: Rejection::NotReady {}
                | Rejection::DaemonFailed {}
                | Rejection::InProgress {}
                | Rejection::StopPending {}
                | Rejection::Internal { .. }
        }
    )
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
    if let Some(reason) = shared.state().rejection() {
        return (rejected(reason), Effects::default());
    }
    // Asks git and touches the file system, so outside the transaction and
    // state lock.
    let prepared = match prepare(shared, action_id, action) {
        Ok(prepared) => prepared,
        Err(e) => return (internal(e), Effects::default()),
    };
    let allocated = prepared.session();
    let put_back = match &prepared.kind {
        Prep::UndoRewind(Ok(Some(put_back))) => Some(put_back.clone()),
        _ => None,
    };
    let (result, fx) = execute_with(shared, action_id, &hash, action, prepared);
    if matches!(
        action,
        Action::CloseProject { .. } | Action::RemoveSidebarProject { .. }
    ) && matches!(
        result,
        ActResult::Rejected {
            reason: Rejection::InProgress {}
        }
    ) {
        // Ownership preparation missed a concurrent database change. Try
        // once more with the same confirmed plan and a fresh snapshot.
        return match prepare(shared, action_id, action) {
            Ok(prepared) => execute_with(shared, action_id, &hash, action, prepared),
            Err(error) => (internal(error), Effects::default()),
        };
    }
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
            unallocate(shared, session);
        }
    }
    (result, fx)
}

/// Removes what [`allocate`] made for `session`, once no row records it.
fn unallocate(shared: &Shared, session: SessionId) {
    let run = chasm_run::run_dir(&shared.paths, &session.to_string(), "1");
    for dir in run.ancestors().skip(1).take(2) {
        let _ = fs::remove_dir(dir);
    }
}

/// What an action needs looked up or made before its transaction.
#[derive(Default)]
struct Prepared {
    /// The worktree it names, as git lists it.
    worktree: Option<terminal::Target>,
    /// The worktree of the session a layout action shows, of a
    /// `SetHarness`'s or a first `Send`'s session, or of a new session's
    /// directory.
    owner: Option<WorktreeRef>,
    /// An `Archive`'s session is being resumed, as seen under the database
    /// lock: a resume that starts later sees it archived.
    resuming: bool,
    /// The modes new sessions start in by harness, for a `NewSession` or
    /// `SetHarness` (`agents.default_mode`).
    default_modes: std::collections::BTreeMap<Harness, AgentMode>,
    /// The config in force, for the profiles sessions start in.
    config: std::sync::Arc<chasm_config::Config>,
    /// What only its own kind of action needs.
    kind: Prep,
}

/// What a session-creating action allocated, with what it carries on from.
type Spawn<T> = Result<(Allocated, T), Rejection>;

/// What one kind of action looked up or made before its transaction.
#[derive(Default)]
enum Prep {
    #[default]
    None,
    /// A `NewSession`'s session, where it forks the session it resumes if
    /// it forks, and the earlier conversation it shows if it resumes one
    /// chasm never ran ([`crate::import`]).
    NewSession(Spawn<(Option<crate::fork::Past>, Option<Vec<Item>>)>),
    /// A `ForkSession`'s session, and what it copies.
    ForkSession(Spawn<crate::fork::Fork>),
    /// A `StartSideChat`'s session, and what it starts from.
    StartSideChat(Box<Spawn<crate::side_chat::Start>>),
    /// A `HandOver`'s session, and what it carries on.
    HandOver(Spawn<crate::handover::HandOver>),
    /// What a `Send` gives the agent, its attachments read from the store.
    Send(Result<Vec<PromptContent>, Rejection>),
    /// A `Rewind`'s prompt and files.
    Rewind(Box<Result<crate::rewind::Prepared, Rejection>>),
    /// The files an `UndoRewind` put back, if its rewind restored them.
    UndoRewind(Result<Option<crate::rewind::PutBack>, Rejection>),
    /// A layout `Place`'s new resource, if it places one.
    Layout(Option<Result<crate::layout::Fresh, Rejection>>),
    /// Where a `ReopenTerminal` starts its run.
    Reopen(terminal::Reopen),
    /// What an `EnsurePopup` found about the popup's current run.
    Popup(Option<terminal::PopupRun>),
    /// What an `EnsureGlobalPopup` found; `None` for an unknown profile.
    GlobalPopup(Option<terminal::GlobalPopup>),
    /// A `StopAgent`'s writes to the agent as of before its state was
    /// read, and whether chasm continues turns a rate limit failed.
    StopAgent(Option<StopAgentSeen>),
    ProjectWork(project_close::Owners),
    CloseProject(project_close::PreparedClose),
}

/// Takes the one kind of preparation its action made, which [`prepare`]
/// made for it.
macro_rules! taken {
    ($name:ident, $variant:ident, $ty:ty) => {
        fn $name(self) -> $ty {
            let Prep::$variant(prepared) = self else {
                unreachable!("prepared before deciding")
            };
            prepared
        }
    };
}

impl Prep {
    taken!(
        new_session,
        NewSession,
        Spawn<(Option<crate::fork::Past>, Option<Vec<Item>>)>
    );
    taken!(fork_session, ForkSession, Spawn<crate::fork::Fork>);
    taken!(
        start_side_chat,
        StartSideChat,
        Box<Spawn<crate::side_chat::Start>>
    );
    taken!(hand_over, HandOver, Spawn<crate::handover::HandOver>);
    taken!(send, Send, Result<Vec<PromptContent>, Rejection>);
    taken!(
        undo_rewind,
        UndoRewind,
        Result<Option<crate::rewind::PutBack>, Rejection>
    );

    fn rewind(self) -> Result<crate::rewind::Prepared, Rejection> {
        let Prep::Rewind(prepared) = self else {
            unreachable!("prepared before deciding")
        };
        *prepared
    }

    /// What a `StopAgent` saw, unless its session was unknown.
    fn stop_agent_seen(self) -> Option<StopAgentSeen> {
        match self {
            Prep::StopAgent(seen) => seen,
            _ => None,
        }
    }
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
    /// What a session-creating action allocated, if it did.
    fn allocated(&self) -> Option<&Allocated> {
        match &self.kind {
            Prep::NewSession(Ok((allocated, _)))
            | Prep::ForkSession(Ok((allocated, _)))
            | Prep::HandOver(Ok((allocated, _))) => Some(allocated),
            Prep::StartSideChat(start) => start.as_ref().as_ref().ok().map(|(a, _)| a),
            _ => None,
        }
    }

    /// The session it allocated a directory for.
    fn session(&self) -> Option<SessionId> {
        match &self.kind {
            Prep::Layout(Some(Ok(fresh))) => fresh.session(),
            _ => self.allocated().map(|(session, ..)| *session),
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
        prepared.default_modes = prepared.config.agents.default_mode.clone();
    }
    match action {
        Action::CloseProject { plan, .. } => {
            prepared.kind = Prep::CloseProject(project_close::prepare_close(shared, plan)?);
        }
        Action::RemoveSidebarProject { .. } => {
            prepared.kind = Prep::ProjectWork(project_close::prepare(shared, None)?);
        }
        Action::KeepSidebarProjects { projects } => {
            prepared.kind = Prep::ProjectWork(project_close::prepare(shared, Some(projects))?);
        }
        Action::Send {
            session,
            text,
            attachments,
            ..
        } => {
            // Reads the attachments from the store.
            prepared.kind = Prep::Send(
                attach::check(&shared.paths, attachments)
                    .map(|()| attach::content(&shared.paths, text, attachments))
                    .map_err(|reason| Rejection::BadAttachment { reason }),
            );
            // A session's first prompt makes its harness the project's last
            // used; git is asked only for that one.
            if !prompted(&shared.db(), &session.to_string()).map_err(|e| e.to_string())? {
                prepared.owner = crate::layout::owner_of(shared, *session)?;
            }
        }
        Action::NewSession {
            cwd,
            harness,
            resume,
            fork,
            ..
        } => {
            // An agent's session goes on in the profile whose files hold
            // it, as known; any other starts in its directory's.
            let known = match resume {
                Some(native) => crate::profile::of_native(shared, *harness, native)
                    .transpose()
                    .map(|known| known.map_err(Into::into)),
                None => None,
            };
            let profile =
                match known.unwrap_or_else(|| crate::profile::for_new(shared, Path::new(cwd))) {
                    Ok(profile) => profile,
                    Err(unplaced) => {
                        prepared.kind = Prep::NewSession(Err(unplaced.rejection(*harness)));
                        return Ok(prepared);
                    }
                };
            let driver = match crate::harness::startable(*harness, &profile) {
                Ok(driver) => driver,
                Err(unavailable) => {
                    prepared.kind = Prep::NewSession(Err(unavailable.into()));
                    return Ok(prepared);
                }
            };
            if resume
                .as_deref()
                .is_some_and(|id| !driver.valid_native_id(id))
            {
                return Err(format!("{resume:?} is not a {harness} session ID"));
            }
            let mut fork_tip = None;
            if *fork {
                let tip = match (harness, resume) {
                    (_, None) => Err(Rejection::CannotFork {
                        reason: "there is no session to fork".into(),
                    }),
                    (Harness::Claude, Some(native)) => {
                        crate::fork::claude_tip(shared, native, &profile)
                    }
                    // No chasm session runs it yet, so the agent's own
                    // store is all there is to check.
                    (_, Some(native)) => driver
                        .fork_check(shared, &profile, "", native, crate::harness::ForkAt::Whole)
                        .map(|()| crate::fork::Past::whole())
                        .map_err(|reason| Rejection::CannotFork { reason }),
                };
                match tip {
                    Ok(tip) => fork_tip = Some(tip),
                    Err(reason) => {
                        prepared.kind = Prep::NewSession(Err(reason));
                        return Ok(prepared);
                    }
                }
            }
            // Before allocating, which leaves a directory to remove.
            // A conversation no chasm session ran is shown above the new
            // session's own. One that can't be read leaves it blank, as it
            // was.
            let owned = match resume {
                Some(native) => owner_of_provider_session(&shared.db(), *harness, native)
                    .map_err(|e| e.to_string())?
                    .is_some(),
                None => false,
            };
            let earlier = match (resume, &fork_tip) {
                (Some(native), None) if !owned => {
                    crate::import::of(shared, *harness, native, &profile)
                }
                _ => None,
            };
            prepared.owner = crate::layout::owner_of_new(shared, Path::new(cwd))?;
            prepared.kind = Prep::NewSession(
                allocate(shared, cwd, &profile).map(|allocated| (allocated, (fork_tip, earlier))),
            );
        }
        Action::ForkSession { session, at } => {
            prepared.kind = Prep::ForkSession(match crate::fork::prepare(shared, *session, at) {
                Ok(fork) => {
                    prepared.owner = crate::layout::owner_of_new(shared, Path::new(&fork.cwd))?;
                    allocate(shared, &fork.cwd, &fork.profile).map(|allocated| (allocated, fork))
                }
                Err(reason) => Err(reason),
            });
        }
        Action::StartSideChat { session, question } => {
            // Before anything is read, forked or allocated.
            if question.trim().is_empty() {
                prepared.kind = Prep::StartSideChat(Box::new(Err(Rejection::CannotFork {
                    reason: "the question is empty".into(),
                })));
                return Ok(prepared);
            }
            prepared.owner = crate::layout::owner_of(shared, *session)?;
            let placeable = prepared.owner.is_some();
            prepared.kind = Prep::StartSideChat(Box::new(
                match crate::side_chat::prepare(shared, *session, question, placeable) {
                    Ok(start) => fits(shared, action_id, start.harness, &start.profile, question)
                        .and_then(|()| allocate(shared, &start.cwd, &start.profile))
                        .map(|allocated| (allocated, start)),
                    Err(reason) => Err(reason),
                },
            ));
        }
        // Its own directory and profile are its parent's.
        Action::ReopenSideChat { session } => {
            prepared.owner = crate::layout::owner_of(shared, *session)?;
        }
        Action::HandOver { session, to } => {
            prepared.kind = Prep::HandOver(match crate::handover::prepare(shared, *session, *to) {
                Ok(handover) => {
                    prepared.owner = crate::layout::owner_of_new(shared, Path::new(&handover.cwd))?;
                    allocate(shared, &handover.cwd, &handover.profile)
                        .map(|allocated| (allocated, handover))
                }
                Err(reason) => Err(reason),
            });
        }
        Action::SetHarness { session, .. } => {
            prepared.owner = crate::layout::owner_of(shared, *session)?;
        }
        Action::Rewind { session, to, files } => {
            prepared.kind = Prep::Rewind(Box::new(crate::rewind::prepare(
                shared, *session, to, *files,
            )));
        }
        // An undo answers once the files are back.
        Action::UndoRewind { session, rewind } => {
            prepared.kind = Prep::UndoRewind(crate::rewind::put_back(
                shared, action_id, *session, *rewind,
            ));
        }
        Action::Layout(layout) => {
            prepared.owner = match crate::layout::shows_agent(layout) {
                Some(session) => crate::layout::owner_of(shared, session)?,
                None => None,
            };
            prepared.kind =
                Prep::Layout(crate::layout::prepare(shared, layout, worktree.as_ref())?);
        }
        Action::ReopenTerminal {
            terminal,
            expected_run,
            fallback_to_worktree,
        } => {
            prepared.kind = Prep::Reopen(terminal::prepare_reopen(
                shared,
                *terminal,
                *expected_run,
                *fallback_to_worktree,
            )?);
        }
        Action::EnsurePopup { worktree: w } => {
            if let Some(terminal::Target::Worktree(path)) = &worktree {
                let of = terminal::PopupOf::Worktree {
                    project: &w.project.0,
                    path,
                };
                prepared.kind = Prep::Popup(terminal::prepare_popup(shared, of)?);
            }
        }
        Action::EnsureGlobalPopup { profile } => {
            prepared.kind =
                Prep::GlobalPopup(terminal::prepare_global(shared, profile.as_deref())?);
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
    let target = target(action);
    let session = target.session().map(|s| s.to_string());
    let known = match &session {
        Some(s) => match session_row(&shared.db(), s) {
            Ok(row) => row.is_some(),
            Err(e) => return (internal(e), fx),
        },
        None => true,
    };
    // Before its state is read, so a write that state may miss shows.
    if let (Some(s), Action::StopAgent { .. }, true) = (&session, action, known) {
        prepared.kind = match crate::idle_stop::writes_mark(&shared.db(), s) {
            Ok(writes_mark) => Prep::StopAgent(Some(StopAgentSeen {
                writes_mark,
                continuing: shared.settings.config().agents.auto_continue,
            })),
            Err(e) => return (internal(e), fx),
        };
    }
    let mut live = match (target, &session) {
        (ActionTarget::SessionLive(_), Some(s)) if known => match shared.engine().live(s) {
            Ok(live) => Some(live),
            Err(e) => return (internal(e), fx),
        },
        _ => None,
    };

    // Before the first turn the app uses the directory's probe catalog.
    // Validate against the same list, without holding the transaction.
    if let (Some(state), Some(id), Action::SetSpeed { .. } | Action::SetModel { .. }) =
        (&mut live, &session, action)
        && (state.models.is_empty() || state.model.is_none())
    {
        let row = shared.db().query_row(
            "SELECT harness, cwd, speed IS NOT NULL FROM sessions WHERE session_id = ?1",
            [id],
            |r| {
                Ok((
                    crate::harness::column(r, 0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        );
        if let Ok((harness @ (Harness::Claude | Harness::Codex), cwd, has_speed)) = row
            && (has_speed || matches!(action, Action::SetSpeed { .. }))
        {
            let cwd = std::path::Path::new(&cwd);
            if state.models.is_empty()
                && let Some(catalog) = shared.engine().catalog(id, harness, cwd)
            {
                state.models = catalog.models;
            }
            if state.model.is_none()
                && let Ok(profile) = shared.engine().profile_of(id)
            {
                let config = (harness == Harness::Claude && !profile.is_configured())
                    .then(|| shared.engine().claude_config_for(cwd))
                    .flatten();
                state.model =
                    crate::harness::defaults::of_session(&profile, harness, cwd, None, config)
                        .model
                        .map(|m| m.value().to_owned());
            }
        }
    }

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
        prepared.allocated().map(|(_, cwd, _)| cwd.as_str()),
        match &prepared.worktree {
            Some(terminal::Target::Worktree(path)) => Some(path.as_str()),
            _ => None,
        },
        matches!(prepared.kind, Prep::Layout(Some(Ok(_)))),
        match &prepared.kind {
            Prep::Reopen(terminal::Reopen::In(cwd)) => Some(cwd.as_str()),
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
    if let Action::Archive { session, .. }
    | Action::StopAgent { session, .. }
    | Action::Rewind { session, .. } = action
    {
        prepared.resuming = shared.resuming(&session.to_string());
    }
    let close_evidence =
        matches!(action, Action::CloseProject { .. }).then(|| shared.engine().close_evidence());
    let result = if let Some(reason) = st.rejection() {
        Ok(rejected(reason))
    } else if !known {
        Ok(rejected(Rejection::NotFound {}))
    } else {
        // A rejection keeps none of what deciding it wrote.
        tx.savepoint().and_then(|sp| {
            let result = decide(
                &sp,
                Ctx {
                    st: &st,
                    worktree_ops: &shared.worktree_ops,
                    steps: &shared.steps,
                    close_evidence: close_evidence.as_deref(),
                },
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
    if retryable(&result) {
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
    let cleanup = match action {
        Action::Interrupt { session, turn } if matches!(result, ActResult::Done { .. }) => Some(
            shared
                .engine()
                .secrets
                .interrupt(&session.to_string(), *turn),
        ),
        _ => None,
    };
    drop(close_evidence);
    drop(st);
    if let Some(cleanup) = cleanup {
        cleanup();
    }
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

/// The driver of `session`'s harness.
fn driver_of(tx: &Connection, session: &str) -> rusqlite::Result<&'static dyn HarnessDriver> {
    crate::harness::session_harness(tx, session).map(crate::harness::driver)
}

/// The chasm session, not archived, whose conversation is `harness`'s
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
                 WHERE d.session_id = p.session_id AND d.kind = 'archived') \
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

/// The archived chasm session that last ran `harness`'s session `native`,
/// when [`owner_of_provider_session`] finds none: restoring it brings the
/// conversation back, transcript and all. Not one a rewind of it went back
/// from.
pub(crate) fn archived_owner_of_provider_session(
    db: &Connection,
    harness: Harness,
    native: &str,
) -> rusqlite::Result<Option<SessionId>> {
    let id: Option<String> = db
        .prepare_cached(
            "SELECT p.session_id FROM provider_sessions p \
             JOIN sessions s ON s.session_id = p.session_id \
             WHERE p.provider_session_id = ?1 AND coalesce(s.harness, ?3) = ?2 \
               AND s.side_chat_of IS NULL \
               AND EXISTS (SELECT 1 FROM dispositions d \
                 WHERE d.session_id = p.session_id AND d.kind = 'archived') \
               AND NOT EXISTS (SELECT 1 FROM session_rewinds r \
                 WHERE r.session_id = p.session_id AND r.provider = p.provider_session_id) \
             ORDER BY s.created_at DESC LIMIT 1",
        )?
        .query_row(
            params![native, harness.as_str(), Harness::Claude.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id.and_then(|id| id.parse().ok()))
}

/// The chasm session, archived or not, that last ran `harness`'s session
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

/// Records `parent` as the agent that started `session`.
pub(crate) fn set_parent(
    tx: &Connection,
    session: SessionId,
    parent: Option<SessionId>,
) -> rusqlite::Result<()> {
    let Some(parent) = parent else {
        return Ok(());
    };
    tx.execute(
        "UPDATE sessions SET parent_session = ?1 WHERE session_id = ?2",
        params![parent.to_string(), session.to_string()],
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

/// Gives a fresh session the model and effort its first turn takes, as
/// [`Action::SetModel`] and [`Action::SetEffort`] would, for choices
/// already checked against its harness.
pub(crate) fn start_choices(
    tx: &Connection,
    session: SessionId,
    model: Option<&str>,
    effort: Option<&str>,
    action_id: ActionId,
) -> rusqlite::Result<()> {
    if model.is_none() && effort.is_none() {
        return Ok(());
    }
    tx.execute(
        "UPDATE sessions SET model = coalesce(?1, model), \
         model_action = CASE WHEN ?1 IS NULL THEN model_action ELSE ?3 END, \
         effort = coalesce(?2, effort), \
         effort_action = CASE WHEN ?2 IS NULL THEN effort_action ELSE ?3 END \
         WHERE session_id = ?4",
        params![model, effort, action_id.to_string(), session.to_string()],
    )?;
    Ok(())
}

fn takes_default(ask_approvals: bool, default: AgentMode) -> bool {
    !(ask_approvals && matches!(default, AgentMode::Auto | AgentMode::Bypass))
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
/// session's mode, for a harness with modes, and for one with approval
/// modes, asking unless `mode` bypasses permissions.
/// Chosen again, a mode is given again: the agent may have left it.
fn put_in_mode(
    tx: &Connection,
    id: &str,
    harness: Harness,
    mode: AgentMode,
    action_id: ActionId,
) -> rusqlite::Result<()> {
    if !harness.modes().is_empty() {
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

/// Whether `text`, sent as a prompt with no attachments by `action_id`,
/// fits in one write to an agent of `harness` in `profile`.
fn fits(
    shared: &Shared,
    action_id: ActionId,
    harness: Harness,
    profile: &Profile,
    text: &str,
) -> Result<(), Rejection> {
    let driver = crate::harness::driver(harness);
    let content = attach::content(&shared.paths, text, &[]);
    match crate::harness::prompt_fits(
        driver,
        action_id,
        &content,
        MAX_WRITE,
        &profile.harness_env(),
    ) {
        true => Ok(()),
        false => Err(Rejection::BadAttachment {
            reason: format!("the prompt is over the {MAX_WRITE}-byte limit"),
        }),
    }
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

/// What deciding an action reads, besides the action: the transaction, the
/// state locked for it, the session's live evidence and the time it is
/// decided at.
#[derive(Clone, Copy)]
struct Env<'a> {
    tx: &'a Connection,
    st: &'a State,
    /// What worktree operations, rebases, merges and unlocks hold.
    worktree_ops: &'a crate::worktree::Running,
    /// The file steps rewinds and undos take.
    steps: &'a crate::rewind::Steps,
    action_id: ActionId,
    live: &'a LiveState,
    now: i64,
    /// The config in force, for the profiles sessions start in.
    config: &'a chasm_config::Config,
    /// An `Archive`'s session is being resumed, as seen under the database
    /// lock.
    resuming: bool,
}

/// What deciding reads of chasmd's state besides the database.
struct Ctx<'a> {
    st: &'a State,
    worktree_ops: &'a crate::worktree::Running,
    steps: &'a crate::rewind::Steps,
    close_evidence: Option<&'a HashMap<String, crate::session::CloseEvidence>>,
}

fn decide(
    tx: &Connection,
    ctx: Ctx<'_>,
    action_id: ActionId,
    action: &Action,
    live: Option<&LiveState>,
    prepared: Prepared,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    let default_live = LiveState::default();
    let config = prepared.config.clone();
    let Ctx {
        st,
        worktree_ops,
        steps,
        close_evidence,
    } = ctx;
    let env = Env {
        tx,
        st,
        worktree_ops,
        steps,
        action_id,
        live: live.unwrap_or(&default_live),
        now: now_ms(),
        config: &config,
        resuming: prepared.resuming,
    };
    // A side chat has no name of its own, and is archived or set aside only
    // with its parent, or deleted: on its own it would drop out of sight.
    if let Action::RenameSession { session, .. }
    | Action::Archive { session, .. }
    | Action::Snooze { session, .. } = action
        && crate::side_chat::is_side_chat(tx, *session)?
    {
        return Ok(rejected(Rejection::Unsupported {}));
    }
    Ok(match action {
        // Never here: [`route`] sends these elsewhere, and [`execute`] only
        // takes what it calls transactional. Listed, not wild-carded, so a
        // new action must be placed.
        Action::DeleteSideChat { .. }
        | Action::DeleteHistory { .. }
        | Action::CreateWorktree { .. }
        | Action::RecreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. }
        | Action::UnlockWorktree { .. }
        | Action::RebaseWorktree { .. }
        | Action::MergeWorktree { .. }
        | Action::OpenProject { .. }
        | Action::CreateProject { .. }
        | Action::DismissRunaway { .. }
        | Action::StopProcesses { .. }
        | Action::StopJob { .. }
        | Action::SetDefaultMode { .. }
        | Action::SetConfig { .. }
        | Action::RecheckHarnesses {}
        | Action::MoveProjectProfile { .. }
        | Action::AssignPlaceProfile { .. } => {
            unreachable!("{action:?} is not transactional")
        }
        Action::Layout(layout) => {
            let Prep::Layout(fresh) = prepared.kind else {
                unreachable!("prepared before deciding")
            };
            let (terminals, discarded) = (&mut fx.terminals, &mut fx.discarded);
            if let LayoutAction::Place {
                at: chasm_protocol::layout::Placement::Replace { shell, .. },
                resource,
                ..
            } = layout
            {
                let key = (shell.terminal.to_string(), shell.run.to_string());
                if !matches!(resource, chasm_protocol::layout::PlaceResource::Agent { .. })
                    || !st.runs.get(&key).is_some_and(|run| {
                        matches!(run.state, crate::ctl::RunState::Attached { .. })
                            && run.kind == Some(chasm_shim_protocol::ShimKind::Pty)
                    })
                {
                    return Ok(rejected(Rejection::NotPlaceable {}));
                }
            }
            let mut result = crate::layout::decide(
                tx,
                &prepared.config,
                layout,
                prepared.worktree.as_ref(),
                prepared.owner.as_ref(),
                fresh,
                terminals,
                discarded,
            )?;
            // A reattached terminal can already be running or blocked. New
            // reservations always report their initial state.
            if let LayoutAction::Place {
                resource: chasm_protocol::layout::PlaceResource::Existing { .. },
                ..
            } = layout
                && let ActResult::Done {
                    created: Some(Created::Placed { row: Some(row), .. }),
                    ..
                } = &mut result
                && let Some(t) = &mut row.terminal
                && matches!(t.lifecycle, chasm_protocol::TerminalLifecycle::Starting {})
                && let Some(live) = st.runs.get(&(t.terminal.to_string(), t.run.to_string()))
                && let Some(state) =
                    crate::publish::global::terminals::lifecycle(&live.state, &live.detail)
            {
                t.lifecycle = state;
            }
            result
        }
        Action::CreateShell { .. }
        | Action::EnsurePopup { .. }
        | Action::EnsureGlobalPopup { .. }
        | Action::RunPopup { .. }
        | Action::CloseTerminal { .. }
        | Action::ReopenTerminal { .. } => {
            let (reopen, popup, global) = match prepared.kind {
                Prep::Reopen(reopen) => (Some(reopen), None, None),
                Prep::Popup(popup) => (None, popup, None),
                Prep::GlobalPopup(global) => (None, None, global),
                _ => (None, None, None),
            };
            terminal::decide(
                tx,
                action,
                prepared.worktree.as_ref(),
                reopen,
                popup,
                global,
                &mut fx.terminals,
            )?
        }
        Action::SetUiState { ui_state, profile } => {
            let profile = match profile {
                Some(p) if !crate::ownership::known(&config).contains(p) => {
                    return Ok(rejected(Rejection::NotFound {}));
                }
                Some(p) => p.clone(),
                None => crate::profile::active(tx, &config)?,
            };
            if !crate::layout::set_ui_state(tx, &profile, ui_state)? {
                return Ok(rejected(Rejection::LayoutLimit {}));
            }
            done()
        }
        Action::SetDisplayState { display } => {
            if display.len() > chasm_protocol::DISPLAY_STATE_LIMIT {
                return Ok(rejected(Rejection::LayoutLimit {}));
            }
            crate::layout::set_display_state(tx, display)?;
            done()
        }
        Action::KeepSidebarProjects { projects } => {
            let Prep::ProjectWork(owners) = prepared.kind else {
                unreachable!("project ownership prepared before deciding")
            };
            project_close::keep(env, &owners, projects)?;
            done()
        }
        Action::MoveSidebarProject { project, to } => {
            if !crate::sidebar::place(tx, project, to)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::RemoveSidebarProject { project } => {
            let Prep::ProjectWork(owners) = prepared.kind else {
                unreachable!("project ownership prepared before deciding")
            };
            project_close::remove_empty(env, &owners, project)?
        }
        Action::CloseProject { project, plan } => {
            let Prep::CloseProject(close) = prepared.kind else {
                unreachable!("project close prepared before deciding")
            };
            let evidence = close_evidence.expect("close holds the evidence lock through commit");
            project_close::close(env, fx, close, evidence, project, plan)?
        }
        Action::SetActiveProfile { profile } => {
            if !crate::ownership::known(&config).contains(profile) {
                return Ok(rejected(Rejection::NotFound {}));
            }
            tx.execute(
                "INSERT INTO active_profile (id, profile_id) VALUES (1, ?1) \
                 ON CONFLICT (id) DO UPDATE SET profile_id = excluded.profile_id",
                [profile],
            )?;
            done()
        }
        Action::NewSession { .. }
        | Action::ForkSession { .. }
        | Action::StartSideChat { .. }
        | Action::ReopenSideChat { .. }
        | Action::HandOver { .. }
        | Action::Archive { .. }
        | Action::StopAgent { .. }
        | Action::DiscardUntouched { .. }
        | Action::RenameSession { .. }
        | Action::Rewind { .. }
        | Action::UndoRewind { .. }
        | Action::UndoArchive { .. }
        | Action::Restore { .. }
        | Action::SetHarness { .. }
        | Action::SetApprovals { .. }
        | Action::SetModel { .. }
        | Action::SetMode { .. }
        | Action::SetSpeed { .. }
        | Action::SetEffort { .. } => session::decide(env, fx, prepared, action)?,
        Action::SetDraft { .. }
        | Action::StashDraft { .. }
        | Action::RestoreStashed { .. }
        | Action::DropStashed { .. }
        | Action::Send { .. }
        | Action::Resend { .. }
        | Action::Discard { .. }
        | Action::EditQueued { .. }
        | Action::SendQueuedNow { .. }
        | Action::RemoveQueued { .. }
        | Action::MoveQueued { .. } => composer::decide(env, fx, prepared, action)?,
        Action::AddHeartbeat { .. } | Action::RemoveHeartbeat { .. } => {
            schedule::decide(env, fx, action)?
        }
        Action::MarkSeen { .. }
        | Action::MarkUnread { .. }
        | Action::Approve { .. }
        | Action::ApproveAlways { .. }
        | Action::Deny { .. }
        | Action::Answer { .. }
        | Action::Interrupt { .. }
        | Action::StopPrompt { .. }
        | Action::StopTask { .. }
        | Action::SetGoal { .. }
        | Action::Snooze { .. }
        | Action::Wake { .. }
        | Action::UndoSnooze { .. } => attention::decide(env, fx, action)?,
    })
}

/// Why `session` takes no prompt now, if it doesn't: it is archived, or a
/// run of it is being stopped, which a prompt would only wait behind.
fn fenced(tx: &Connection, session: &str) -> rusqlite::Result<Option<Rejection>> {
    Ok(if disposition::is_archived(tx, session)? {
        Some(Rejection::Archived {})
    } else if stop::pending(tx, session)?.is_some() {
        Some(Rejection::StopPending {})
    } else {
        None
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

/// The work a detached action runs on a thread of its own.
type DetachedWork = fn(&Arc<Shared>, ActionId, &Action) -> Result<Option<Created>, Rejection>;

/// How [`act`] carries out an action.
enum Route<'a> {
    /// Detached, with the connection for canceling a queued merge.
    Land,
    /// [`crate::worktree::act`].
    Worktree,
    /// [`crate::history_delete::act`].
    DeleteHistory,
    OpenProject(&'a str),
    DismissRunaway {
        pid: i32,
        start_us: u64,
    },
    StopProcesses,
    /// Work that waits, so it runs through [`act_detached`].
    Detached(DetachedWork),
    /// Decided in one database transaction by [`execute`].
    Transactional,
}

/// Which path carries out `action`. Exhaustive, so a new action is placed
/// deliberately.
fn route(action: &Action) -> Route<'_> {
    match action {
        Action::CreateWorktree { .. }
        | Action::RecreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. } => Route::Worktree,
        Action::UnlockWorktree { .. }
        | Action::RebaseWorktree { .. }
        | Action::MergeWorktree { .. } => Route::Land,
        Action::DeleteHistory { .. } => Route::DeleteHistory,
        Action::DeleteSideChat { .. } => Route::Detached(crate::side_chat::delete),
        Action::OpenProject { path } => Route::OpenProject(path),
        Action::CreateProject { .. } => Route::Detached(create_project),
        Action::DismissRunaway { pid, start_us } => Route::DismissRunaway {
            pid: *pid,
            start_us: *start_us,
        },
        Action::StopProcesses { .. } => Route::StopProcesses,
        Action::StopJob { .. } => Route::Detached(|shared, id, action| {
            crate::stop_job::stop(shared, id, action).map(|()| None)
        }),
        Action::MoveProjectProfile { .. } | Action::AssignPlaceProfile { .. } => {
            Route::Detached(|shared, id, action| {
                crate::ownership::act(shared, id, action).map(|()| None)
            })
        }
        Action::SetDefaultMode { .. } | Action::SetConfig { .. } => {
            Route::Detached(|shared, id, action| {
                crate::config::set(shared, id, action).map(|()| None)
            })
        }
        Action::RecheckHarnesses {} => Route::Detached(|shared, _, _| {
            shared.publish(GlobalMsg::Harnesses);
            Ok(None)
        }),
        Action::Send { .. }
        | Action::AddHeartbeat { .. }
        | Action::RemoveHeartbeat { .. }
        | Action::Approve { .. }
        | Action::ApproveAlways { .. }
        | Action::Deny { .. }
        | Action::Answer { .. }
        | Action::Interrupt { .. }
        | Action::StopPrompt { .. }
        | Action::StopTask { .. }
        | Action::SetGoal { .. }
        | Action::SetDraft { .. }
        | Action::StashDraft { .. }
        | Action::RestoreStashed { .. }
        | Action::DropStashed { .. }
        | Action::MarkSeen { .. }
        | Action::MarkUnread { .. }
        | Action::Resend { .. }
        | Action::Discard { .. }
        | Action::EditQueued { .. }
        | Action::SendQueuedNow { .. }
        | Action::RemoveQueued { .. }
        | Action::MoveQueued { .. }
        | Action::Snooze { .. }
        | Action::Wake { .. }
        | Action::UndoSnooze { .. }
        | Action::Archive { .. }
        | Action::StopAgent { .. }
        | Action::UndoArchive { .. }
        | Action::Restore { .. }
        | Action::RenameSession { .. }
        | Action::SetHarness { .. }
        | Action::SetApprovals { .. }
        | Action::SetModel { .. }
        | Action::SetMode { .. }
        | Action::SetSpeed { .. }
        | Action::SetEffort { .. }
        | Action::Rewind { .. }
        | Action::UndoRewind { .. }
        | Action::NewSession { .. }
        | Action::ForkSession { .. }
        | Action::StartSideChat { .. }
        | Action::ReopenSideChat { .. }
        | Action::HandOver { .. }
        | Action::SetUiState { .. }
        | Action::SetDisplayState { .. }
        | Action::KeepSidebarProjects { .. }
        | Action::MoveSidebarProject { .. }
        | Action::RemoveSidebarProject { .. }
        | Action::CloseProject { .. }
        | Action::SetActiveProfile { .. }
        | Action::CreateShell { .. }
        | Action::EnsurePopup { .. }
        | Action::EnsureGlobalPopup { .. }
        | Action::RunPopup { .. }
        | Action::CloseTerminal { .. }
        | Action::ReopenTerminal { .. }
        | Action::DiscardUntouched {}
        | Action::Layout(_) => Route::Transactional,
    }
}

fn act(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    match route(action) {
        Route::Land => {
            let client = conn.clone();
            return act_detached(
                shared,
                conn,
                action_id,
                action,
                move |shared, id, action| crate::worktree::land(shared, id, action, &client),
            );
        }
        Route::Worktree => return crate::worktree::act(shared, conn, action_id, action),
        Route::DeleteHistory => {
            return crate::history_delete::act(shared, conn, action_id, action);
        }
        Route::OpenProject(path) => return open_project(shared, conn, action_id, path),
        Route::DismissRunaway { pid, start_us } => {
            return dismiss_runaway(shared, conn, action_id, pid, start_us);
        }
        Route::StopProcesses => {
            return crate::removal::stop_processes(shared, conn, action_id, action);
        }
        Route::Detached(work) => return act_detached(shared, conn, action_id, action, work),
        Route::Transactional => {}
    }
    let (result, fx) = execute(shared, action_id, action);
    // A pane closed, or a popup replaced, closes terminals: a replaced
    // popup's row goes before its replacement's, so a worktree never
    // shows two.
    let replaced = matches!(
        action,
        Action::EnsurePopup { .. } | Action::EnsureGlobalPopup { .. }
    ) && fx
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
        // The layout showing a new terminal goes out before its row: the
        // sidebar lists a shell no layout shows on a line of its own, so
        // with the row first the app could draw that line for a frame.
        if places_terminal(action, &result) {
            shared.publish(GlobalMsg::Workspace);
        }
        shared.publish(GlobalMsg::Terminal(terminal));
    }
    for effect in fx.terminals {
        terminal::apply(shared, effect);
    }
    // Before the layout that no longer shows them, and the `Ack`; a
    // replay checks every row again, as its first may still be on its way.
    let discards = closes_panes(action, &result)
        || matches!(action, Action::Archive { .. } | Action::DiscardUntouched {});
    crate::discard::forget(shared, &fx.discarded, discards);
    if let Action::SetSpeed { session, .. }
    | Action::SetModel { session, .. }
    | Action::SetHarness { session, .. } = action
    {
        shared.engine().control_changed(&session.to_string());
    }
    if let Some((session, run)) = &fx.kick {
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.clone(), run.clone()));
    }
    // The row shows the stop with the disposition, once the `Ack` reaches
    // the global actor.
    // Ahead of the `Ack`, which reads the action's session's again.
    let closed = match (action, &result) {
        (Action::CloseProject { plan, .. }, ActResult::Done { .. }) => Some(plan),
        _ => None,
    };
    let dispositions = closed
        .into_iter()
        .flat_map(|plan| plan.agents.iter().chain(&plan.side_chats))
        .chain(fx.dispositions.iter().filter(|_| closed.is_none()));
    for session in dispositions {
        shared.engine().control_changed(&session.to_string());
        shared.publish(GlobalMsg::Disposition(*session));
    }
    for (session, run) in fx.stops {
        shared.engine().control_changed(&session);
        shared.wake_stop(stop::Wake::Run((session, run)));
    }
    if let Some(side_chat) = fx.side_chat {
        shared.poke(&side_chat.to_string());
    }
    let session = target(action).session().map(|s| s.to_string());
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
        | Action::SetSpeed { session, .. }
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
            | Action::SetDisplayState { .. }
            | Action::KeepSidebarProjects { .. }
            | Action::MoveSidebarProject { .. }
            | Action::RemoveSidebarProject { .. }
            | Action::CloseProject { .. }
            | Action::SetActiveProfile { .. }
            | Action::Layout(_)
            | Action::CloseTerminal { .. }
            | Action::NewSession { .. }
            | Action::ForkSession { .. }
            | Action::StartSideChat { .. }
            | Action::ReopenSideChat { .. }
            | Action::HandOver { .. }
            | Action::CreateShell { .. }
            | Action::Archive { .. }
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
            | Action::Archive { session, .. }
            | Action::UndoArchive { session, .. }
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

/// What a detached action's replays wait for: its result, once it has one.
type Slot = Arc<(std::sync::Mutex<Option<ActResult>>, std::sync::Condvar)>;

/// The detached actions running now, by id and payload hash
/// ([`act_detached`]).
pub(crate) type Detached = std::sync::Mutex<Vec<(ActionId, Vec<u8>, Slot)>>;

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
    work: impl FnOnce(&Arc<Shared>, ActionId, &Action) -> Result<Option<Created>, Rejection>
    + Send
    + 'static,
) {
    let ack = move |conn: &Conn, result| {
        conn.push_global(ServerMsg::Ack { action_id, result });
    };
    let hash = hash(action);
    // Through the global actor, behind the rows the work published.
    let queue_ack = move |shared: &Shared, conn: &Arc<Conn>, result| {
        let (done, _) = mpsc::channel();
        shared.publish(GlobalMsg::Ack(Ack {
            conn: conn.clone(),
            msg: ServerMsg::Ack { action_id, result },
            done,
            disposition: None,
        }));
    };
    let (shared, conn, action) = (shared.clone(), conn.clone(), action.clone());
    let mut running = shared.detached.lock().unwrap_or_else(|e| e.into_inner());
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
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("set");
            queue_ack(&shared, &conn, result);
        });
        return;
    }
    match receipt(&shared.db(), action_id, &hash) {
        // Behind the rows the run published, which may still be queued.
        Ok(Some(result)) => return queue_ack(&shared, &conn, result),
        Ok(None) => {}
        Err(e) => return ack(&conn, internal(e)),
    }
    if let Some(reason) = shared.state().rejection() {
        return ack(&conn, rejected(reason));
    }
    let slot: Slot = Default::default();
    running.push((action_id, hash.clone(), slot.clone()));
    drop(running);
    thread::spawn(move || {
        let worked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            work(&shared, action_id, &action)
        }));
        let result = match worked {
            Ok(Ok(created)) => ActResult::Done {
                created,
                draft_rev: None,
            },
            Ok(Err(reason)) => rejected(reason),
            Err(_) => internal("the action panicked".to_string()),
        };
        if !retryable(&result) {
            let stored = shared.with_db(|db| store_receipt(db, action_id, &hash, &result));
            if let Err(e) = stored {
                eprintln!("chasmd: cannot store the receipt of {action_id}: {e}");
            }
        }
        let (cell, done) = &*slot;
        *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
        done.notify_all();
        // After the receipt is stored, so a replay finds one or the other.
        (shared.detached.lock().unwrap_or_else(|e| e.into_inner()))
            .retain(|(id, ..)| *id != action_id);
        queue_ack(&shared, &conn, result);
    });
}

/// Makes the project a `CreateProject` asks for ([`crate::create`]),
/// detached: it runs git, and a replay finds its receipt.
fn create_project(
    shared: &Arc<Shared>,
    _: ActionId,
    action: &Action,
) -> Result<Option<Created>, Rejection> {
    let Action::CreateProject { path, init } = action else {
        unreachable!("routed by its kind")
    };
    match crate::create::create(shared, Path::new(path), *init) {
        Ok((row, _)) => Ok(Some(Created::Project {
            project: row.id,
            root: row.root,
        })),
        Err(message) => Err(Rejection::CreateProjectFailed {
            path: path.clone(),
            message,
        }),
    }
}

/// Acknowledged once the connection has the snapshot that shows the job
/// dismissed: the jobs actor queues the `Ack` behind it.
fn dismiss_runaway(
    shared: &Arc<Shared>,
    conn: &Arc<Conn>,
    action_id: ActionId,
    pid: i32,
    start_us: u64,
) {
    if let Some(reason) = shared.state().rejection() {
        conn.push_global(ServerMsg::Ack {
            action_id,
            result: rejected(reason),
        });
        return;
    }
    shared.jobs(crate::jobs::JobsMsg::Dismiss {
        pid,
        start_us,
        ack: (conn.clone(), action_id),
    });
}

/// Registers the repository holding `path` through the catalog, or the
/// directory as a folder project if no repository holds it, whose rows
/// reach the global actor ahead of the `Ack` queued behind them. No
/// receipt is kept: registering again finds the same project.
fn open_project(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, path: &str) {
    let rejection = shared.state().rejection();
    let result = match rejection {
        Some(reason) => rejected(reason),
        None => match crate::worktree::open(shared, Path::new(path)) {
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
        },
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
            | Action::EnsureGlobalPopup { .. }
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

/// Whether the action made a terminal in a pane of its own.
fn places_terminal(action: &Action, result: &ActResult) -> bool {
    matches!(
        (action, result),
        (
            Action::CreateShell { .. },
            ActResult::Done {
                created: Some(Created::Terminal { .. }),
                ..
            }
        ) | (
            Action::Layout(_),
            ActResult::Done {
                created: Some(Created::Placed {
                    resource: Placed::Terminal { .. },
                    ..
                }),
                ..
            }
        )
    )
}

/// Whether the action closed panes, and so the terminals they showed.
fn closes_panes(action: &Action, result: &ActResult) -> bool {
    matches!(
        (action, result),
        (
            Action::Layout(LayoutAction::ClosePane { .. } | LayoutAction::CloseTab { .. })
                | Action::CloseProject { .. },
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

    /// A draft saved with a browser note's layout in its text, as a rewind
    /// of an old note drafted it, reaches the composer as the comment with
    /// the layout on its crop, alone or in bulk; undoing the rewind still
    /// finds the note as it drafted it, and takes it out.
    #[test]
    fn an_old_notes_draft_shows_as_its_comment_and_its_rewind_still_undoes() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let id = SessionId(ulid::Ulid::generate());
        insert_session(&db, id, "default", "/", Harness::Claude, false, 0).unwrap();
        let session = id.to_string();
        let layout = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;
        let crop = |layout: Option<&str>| Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: Some("browser-note.png".into()),
            layout: layout.map(str::to_owned),
        };
        let old = chasm_model::browser_note::wire("tighten card", &[crop(Some(layout))]);
        composer::set_draft(&db, &session, DraftRev(1), &old, &[crop(None)]).unwrap();
        let shown = control(&db, &session).unwrap().draft();
        assert_eq!(
            (shown.text.as_str(), shown.attachments),
            ("tighten card", vec![crop(Some(layout))])
        );
        let all = index_controls(&db).unwrap();
        assert_eq!(all[&session].draft().text, "tighten card");
        // Stored as it was.
        assert_eq!(draft(&db, &session).unwrap().unwrap().text, old);
        draft_unprepend(&db, &session, &old, &[crop(None)]).unwrap();
        let left = draft(&db, &session).unwrap().unwrap();
        assert_eq!((left.text.as_str(), left.attachments), ("", vec![]));
    }

    /// Read in bulk, each session's control is what reading it alone gives.
    #[test]
    fn every_sessions_control_read_at_once_is_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let ids: Vec<String> = (0..5)
            .map(|at| {
                let id = SessionId(ulid::Ulid::generate());
                insert_session(&db, id, "default", "/", Harness::Claude, false, at).unwrap();
                id.to_string()
            })
            .collect();
        let sql = [
            "UPDATE sessions SET renamed = 'named', title_claimed = 1 WHERE session_id = ?1",
            "INSERT INTO seen_marks (session_id, run, turn) VALUES (?1, 1, 2)",
            "INSERT INTO drafts (session_id, rev, text) VALUES (?1, 3, 'half')",
            "INSERT INTO stop_intents (session_id, run_id, requested_ms) VALUES (?1, '1', 0)",
        ];
        for (sql, id) in sql.iter().zip(&ids) {
            db.execute(sql, [id]).unwrap();
        }
        // A crashed run's cleanup isn't a user's stop.
        db.execute(
            "INSERT INTO stop_intents (session_id, run_id, requested_ms, cleanup) \
             VALUES (?1, '1', 0, 1)",
            [&ids[0]],
        )
        .unwrap();
        // One with rows in every table.
        db.execute(sql[1], [&ids[2]]).unwrap();
        let busy = &ids[4];
        db.execute(sql[2], [busy]).unwrap();
        db.execute(sql[3], [busy]).unwrap();
        db.execute(
            "UPDATE sessions SET current_run = '1' WHERE session_id = ?1",
            [busy],
        )
        .unwrap();
        for (n, from) in [(1, None), (2, Some("1")), (3, Some("1"))] {
            db.execute(
                "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at, \
                 resume_from) VALUES (?1, ?2, 'p', 'queue', 'queued', ?3, ?4)",
                params![ActionId(ulid::Ulid::generate()).to_string(), busy, n, from],
            )
            .unwrap();
        }
        for (new_run, detail) in [(Some("2"), "started"), (None, "blocked")] {
            db.execute(
                "INSERT INTO resume_attempts (session_id, from_run, new_run, check_result, \
                 detail, created_at) VALUES (?1, '1', ?2, 'match', ?3, 0)",
                params![busy, new_run, detail],
            )
            .unwrap();
        }
        // Prompts in the outbox, one of them written.
        for (n, status) in [(1, "written"), (2, "pending"), (3, "uncertain")] {
            let action = ActionId(ulid::Ulid::generate()).to_string();
            let intent = format!("dispatch:{busy}:1:{action}");
            crate::outbox::enqueue(&db, &intent, busy, "1", "user", b"x", 0).unwrap();
            db.execute(
                "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at, \
                 run, intent_id) VALUES (?1, ?2, ?3, 'queue', 'dispatched', 0, '1', ?4)",
                params![action, busy, format!("sent {n}"), intent],
            )
            .unwrap();
            db.execute(
                "UPDATE outbox SET status = ?1 WHERE intent_id = ?2",
                params![status, intent],
            )
            .unwrap();
        }
        let controls = index_controls(&db).unwrap();
        assert_eq!(controls.len(), ids.len());
        for id in &ids {
            let alone = Control {
                stash: Vec::new(),
                heartbeats: Vec::new(),
                ..control(&db, id).unwrap()
            };
            assert_eq!(controls[id], alone, "session {id}");
        }
        assert_eq!(controls[&ids[0]].titles.renamed.as_deref(), Some("named"));
        assert!(controls[&ids[0]].stopped.is_empty());
        assert_eq!(controls[&ids[3]].stopped, [chasm_model::RunSeq(1)]);
        assert!(controls[&ids[1]].seen.is_some());
        assert!(controls[&ids[2]].draft.is_some() && controls[&ids[2]].seen.is_some());
        let busy = &controls[busy];
        assert_eq!(busy.queued.len(), 3);
        assert_eq!(busy.unwritten, ["sent 2", "sent 3"]);
        assert_eq!(busy.resuming, [chasm_model::RunSeq(1)]);
        assert_eq!(busy.resume_blocked.as_deref(), Some("blocked"));
    }

    /// A side chat is called "Side chat", not "Untitled" or what it was
    /// first asked.
    #[test]
    fn a_side_chat_shows_its_own_title() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let id = SessionId(ulid::Ulid::generate());
        insert_session(&db, id, "default", "/", Harness::Claude, false, 1).unwrap();
        let session = id.to_string();
        let live = LiveState::default();
        assert_eq!(shown_title(&db, &session, &live), None);
        db.execute(
            "UPDATE sessions SET side_chat_of = 'p', generated_title = 'why?' \
             WHERE session_id = ?1",
            [&session],
        )
        .unwrap();
        assert_eq!(
            shown_title(&db, &session, &live).as_deref(),
            Some("Side chat")
        );
    }

    /// A fork takes the choices of whichever session of its harness last
    /// ran the session it forks, archived or not.
    #[test]
    fn a_forks_owner_is_its_harnesss_latest_session_even_archived() {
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
             VALUES (?1, 1, 'archived', 0, NULL, NULL, 'a')",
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
            0,
            Prompt {
                action_id: first,
                session: &session.to_string(),
                text: "hi",
                attachments: &[],
                mode: SendMode::Queue,
                from: Some(PromptSource::Agent { session: sender }),
            },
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
            Ctx {
                st: &State::default(),
                worktree_ops: &crate::worktree::Running::default(),
                steps: &crate::rewind::Steps::default(),
                close_evidence: None,
            },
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
        let allocated = || {
            (
                SessionId(ulid::Ulid::generate()),
                gone.clone(),
                "default".to_owned(),
            )
        };
        let chat = (
            Action::ForkSession {
                session: source,
                at: chasm_model::ItemId::message_block(chasm_model::RunSeq(1), "m", 0),
            },
            Prep::ForkSession(Ok((
                allocated(),
                crate::fork::Fork {
                    cwd: gone.clone(),
                    profile: Profile::implicit(),
                    harness: Harness::Claude,
                    ask_approvals: false,
                    provider: "p".into(),
                    resume_at: "m".into(),
                    items: Vec::new(),
                },
            ))),
        );
        // History's Fork.
        let history = (
            Action::NewSession {
                parent: None,
                harness: Harness::Claude,
                cwd: gone.clone(),
                resume: Some("p".into()),
                fork: true,
                ask_approvals: false,
            },
            Prep::NewSession(Ok((
                allocated(),
                (
                    Some(crate::fork::Past {
                        resume_at: "m".into(),
                        model: None,
                        mode: None,
                    }),
                    None,
                ),
            ))),
        );
        for (action, kind) in [chat, history] {
            let prepared = Prepared {
                kind,
                ..Prepared::default()
            };
            let result = decide(
                &db,
                Ctx {
                    st: &State::default(),
                    worktree_ops: &crate::worktree::Running::default(),
                    steps: &crate::rewind::Steps::default(),
                    close_evidence: None,
                },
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
            start(Harness::Claude, false, Some(AgentMode::Auto)),
            (s("auto"), false)
        );
        assert_eq!(
            start(Harness::Claude, true, Some(AgentMode::Auto)),
            (None, true)
        );
        assert_eq!(
            start(Harness::Claude, false, Some(Bypass)),
            (s("bypassPermissions"), false)
        );
        assert_eq!(start(Harness::Codex, false, None), (None, false));
        assert_eq!(
            start(Harness::Codex, false, Some(Default)),
            (s("default"), true)
        );
        assert_eq!(
            start(Harness::Codex, false, Some(AgentMode::AcceptEdits)),
            (s("acceptEdits"), true)
        );
        assert_eq!(start(Harness::Codex, true, Some(Bypass)), (None, true));
        assert_eq!(start(Harness::Agy, false, Some(Plan)), (s("plan"), true));
        assert_eq!(
            start(Harness::Agy, false, Some(Bypass)),
            (s("bypassPermissions"), false)
        );
        assert_eq!(start(Harness::Agy, true, None), (None, true));
    }
}
