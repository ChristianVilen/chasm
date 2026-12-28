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
//! request is open, a prompt is on its way to its agent, or a resume is
//! under way. The transaction keeps its queued prompts as stashed drafts,
//! archives the session, removes its pane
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
    ActResult, Action, BusyReason, Created, Draft, DraftRev, ProjectId, QueuePlace, QueuedPrompt,
    Rejection, SendMode, ServerMsg, SessionRole, SnoozeUntil, StashedDraft, WorktreeRef,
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
mod query;
mod routing;
mod schedule;
mod session;
pub(crate) use session::stash_queued;
#[cfg(test)]
mod tests;
mod watch;
mod worker;

pub(crate) use attention::interrupt_payload;
use composer::*;
pub(crate) use composer::{
    Prompt, SystemPrompt, draft_prepend, draft_unprepend, move_queued, queue, queue_system_prompt,
    queued_to_draft,
};
use query::*;
pub use query::{
    Control, LIVE_FINDING_ITEMS, LIVE_FINDINGS, Sent, Titles, control, index_controls,
    queued_actions, seen, title_over, titles, turn_key,
};
pub(crate) use query::{draft, resume_blocked, shown_title, unsent};
use routing::{
    ActionTarget, Route, closes_panes, places_terminal, route, target, terminal_changed,
};
pub use worker::Worker;
use worker::create_project;
pub(crate) use worker::{Detached, act_detached, stop_task};

/// The longest name [`Action::RenameSession`] or [`Action::RenameProject`] keeps, in characters.
pub(crate) const RENAMED_MAX: usize = 200;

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
    /// What the action's session, a side chat, shows above its timeline
    /// changed with its first prompt.
    reseeded: bool,
    /// Side chats whose disposition changed with the action's session's.
    dispositions: Vec<SessionId>,
    /// The sessions whose prompts didn't go and hold what was sent since.
    retired: Vec<SessionId>,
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
    /// A session begun from an earlier conversation, and that conversation,
    /// whose images are written out.
    earlier: Option<(SessionId, Vec<chasm_model::Item>)>,
    /// The moves that sessions archived meanwhile waited for.
    withdrawn: Vec<ActionId>,
}

/// Whether `result` is left unstored as a receipt, so sending the action
/// again decides it anew.
pub(crate) fn retryable(result: &ActResult) -> bool {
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
pub(crate) fn unallocate(shared: &Shared, session: SessionId) {
    let run = chasm_run::run_dir(&shared.paths, &session.to_string(), "1");
    for dir in run.ancestors().skip(1).take(2) {
        let _ = fs::remove_dir(dir);
    }
}

/// What an action needs looked up or made before its transaction.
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
    /// What a `NewSession`'s session starts with of the user's last picks,
    /// or a `SetHarness`'s if it changes.
    start: chasm_protocol::StartPick,
    /// The config in force, for the profiles sessions start in.
    config: std::sync::Arc<chasm_config::Config>,
    /// What a side chat starts from, for the `Send` or `SetGoal` that is
    /// its first prompt ([`crate::side_chat::begin`]).
    begins: Result<Option<Box<crate::side_chat::Context>>, Rejection>,
    /// What only its own kind of action needs.
    kind: Prep,
}

impl Default for Prepared {
    fn default() -> Self {
        Self {
            worktree: None,
            owner: None,
            resuming: false,
            default_modes: Default::default(),
            start: Default::default(),
            config: Default::default(),
            begins: Ok(None),
            kind: Prep::None,
        }
    }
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
    /// A `SetProjectIcon`'s icon as it is stored.
    ProjectIcon(Result<Option<chasm_protocol::ProjectIcon>, Rejection>),
    ProjectWork(project_close::Owners),
    CloseProject(project_close::PreparedClose),
    /// The reports an `AddHeartbeat`'s wake-up carries on from the turn
    /// that armed it, if it carries any.
    AddHeartbeat(Option<crate::schedule::Carry>),
    /// An `AddWatch`'s spec, its programs and model found.
    AddWatch(Box<Result<chasm_protocol::WatchSpec, Rejection>>),
    /// What a `SetModel` or `SetEffort` the user picked is judged by, unless
    /// its session is unknown.
    Pick(Option<Box<crate::last_pick::Picking>>),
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

    /// What an `AddHeartbeat`'s wake-up carries on, if anything.
    fn carry(self) -> Option<crate::schedule::Carry> {
        match self {
            Prep::AddHeartbeat(carry) => carry,
            _ => None,
        }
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

/// What a prompt of `text` and `attachments` sends, its attachments read
/// from the store.
fn prepare_prompt(shared: &Shared, text: &str, attachments: &[Attachment]) -> Prep {
    Prep::Send(
        attach::check(&shared.paths, text, attachments)
            .map(|()| attach::content(&shared.paths, text, attachments))
            .map_err(|reason| Rejection::BadAttachment { reason }),
    )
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
        Action::SetProjectIcon { project, icon } => {
            // Copies the image, or finds it in the repository.
            let icon = (icon.as_ref())
                .map(|icon| crate::project_icon::lasting(shared, project, icon))
                .transpose()
                .map_err(|reason| Rejection::BadProjectIcon { reason });
            prepared.kind = Prep::ProjectIcon(icon);
        }
        Action::CloseProject { plan, .. } => {
            prepared.kind = Prep::CloseProject(project_close::prepare_close(shared, plan)?);
        }
        Action::RemoveSidebarProject { .. } => {
            prepared.kind = Prep::ProjectWork(project_close::prepare(shared, None)?);
        }
        Action::KeepSidebarProjects { projects } => {
            prepared.kind = Prep::ProjectWork(project_close::prepare(shared, Some(projects))?);
        }
        Action::SaveQueuedEdit {
            text, attachments, ..
        } => prepared.kind = prepare_prompt(shared, text, attachments),
        Action::Send { session, text, .. } | Action::SendReview { session, text, .. } => {
            let attachments: &[Attachment] = match action {
                Action::Send { attachments, .. } => attachments,
                _ => &[],
            };
            prepared.kind = prepare_prompt(shared, text, attachments);
            prepared.begins = crate::side_chat::begin(shared, *session, text, attachments)
                .map(|context| context.map(Box::new));
            // A session's first prompt makes its harness the project's last
            // used; git is asked only for that one.
            if !prompted(&shared.db(), &session.to_string()).map_err(|e| e.to_string())? {
                prepared.owner = crate::layout::owner_of(shared, *session)?;
            }
        }
        Action::SetGoal {
            session,
            change: chasm_model::GoalChange::Set { objective },
        } => {
            prepared.begins = crate::side_chat::begin(shared, *session, objective, &[])
                .map(|context| context.map(Box::new));
        }
        Action::NewSession {
            cwd,
            harness,
            resume,
            fork,
            model,
            effort,
            last_picked,
            ..
        } => {
            // Before anything else looks at it.
            shared.listing.dir(Path::new(cwd))?;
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
            let allocated = allocate(shared, cwd, &profile);
            if let Ok((_, cwd, _)) = &allocated
                && *last_picked
                && resume.is_none()
                && model.is_none()
                && effort.is_none()
            {
                prepared.start =
                    crate::last_pick::starting(shared, *harness, Path::new(cwd), &profile);
            }
            prepared.kind =
                Prep::NewSession(allocated.map(|allocated| (allocated, (fork_tip, earlier))));
        }
        Action::ForkSession { session, at } => {
            prepared.kind =
                Prep::ForkSession(match crate::fork::prepare(shared, *session, at.as_ref()) {
                    Ok(fork) => {
                        prepared.owner = crate::layout::owner_of_new(shared, Path::new(&fork.cwd))?;
                        allocate(shared, &fork.cwd, &fork.profile)
                            .map(|allocated| (allocated, fork))
                    }
                    Err(reason) => Err(reason),
                });
        }
        Action::StartSideChat { session, question } => {
            // Before anything is read, forked or allocated.
            if question.as_ref().is_some_and(|q| q.trim().is_empty()) {
                prepared.kind = Prep::StartSideChat(Box::new(Err(Rejection::CannotFork {
                    reason: "the question is empty".into(),
                })));
                return Ok(prepared);
            }
            prepared.owner = crate::layout::owner_of(shared, *session)?;
            let placeable = prepared.owner.is_some();
            prepared.kind = Prep::StartSideChat(Box::new(
                match crate::side_chat::prepare(shared, *session, question.as_deref(), placeable) {
                    Ok(start) => question
                        .as_deref()
                        .map_or(Ok(()), |question| {
                            fits(shared, action_id, start.harness, &start.profile, question)
                        })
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
        Action::SetModel {
            session,
            picked: true,
            ..
        }
        | Action::SetEffort {
            session,
            picked: true,
            ..
        } => {
            let picking = crate::last_pick::Picking::read(shared, *session)?;
            prepared.kind = Prep::Pick(picking.map(Box::new));
        }
        Action::SetHarness { session, harness } => {
            prepared.owner = crate::layout::owner_of(shared, *session)?;
            let id = session.to_string();
            let row = session_row(&shared.db(), &id).map_err(|e| e.to_string())?;
            if let Some((cwd, None)) = row
                && let Ok(profile) = shared.engine().profile_of(&id)
            {
                prepared.start =
                    crate::last_pick::starting(shared, *harness, Path::new(&cwd), &profile);
            }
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
        // A wake-up an agent arms for itself, as it ends a turn other
        // agents wait on, carries their reports on.
        Action::AddHeartbeat {
            session,
            cadence: chasm_protocol::HeartbeatCadence::At { .. },
            from: Some(from),
            ..
        } if from == session => {
            prepared.kind = Prep::AddHeartbeat(crate::report::carry(shared, *session));
        }
        Action::AddWatch {
            session, proposal, ..
        } => {
            // Reading the models may wait for an agent to list them.
            let models = |harness, cwd: &str, profile| {
                (shared.engine()).start_models(harness, Path::new(cwd), profile)
            };
            let resolved = watch::resolve(
                || shared.db(),
                &prepared.config,
                crate::watches::runner::watch_bin(),
                &models,
                *session,
                proposal,
            )
            .map_err(|e| e.to_string())?;
            prepared.kind = Prep::AddWatch(Box::new(resolved));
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
        // But one that was a run's chat is told apart from a wrong ID.
        match (action, &session) {
            (Action::Restore { .. }, Some(session)) => {
                crate::automation::over::chat_deleted(&tx, session).map(|deleted| {
                    rejected(match deleted {
                        true => crate::automation::over::deleted_chat(),
                        false => Rejection::NotFound {},
                    })
                })
            }
            _ => Ok(rejected(Rejection::NotFound {})),
        }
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
    // Committed with the state lock held, so a run checked writable is
    // still attached when its row is.
    if let Err(e) = store_receipt(&tx, action_id, hash, &result).and_then(|()| tx.commit()) {
        drop(st);
        drop(db);
        // A full disk doesn't keep an agent from being stopped.
        let stopped = matches!(action, Action::StopAgent { .. })
            && !fx.stops.is_empty()
            && (fx.stops.iter())
                .all(|(s, run)| crate::stop::unrecorded(shared, s, run, &e.to_string()));
        let result = if stopped { result } else { internal(e) };
        return (result, Effects::default());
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
pub(crate) fn startable_now(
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
        .prepare_cached(&format!(
            "SELECT p.session_id FROM provider_sessions p \
             JOIN sessions s ON s.session_id = p.session_id \
             WHERE p.provider_session_id = ?1 AND coalesce(s.harness, ?3) = ?2 \
               AND {} \
               AND EXISTS (SELECT 1 FROM dispositions d \
                 WHERE d.session_id = p.session_id AND d.kind = 'archived') \
               AND NOT EXISTS (SELECT 1 FROM session_rewinds r \
                 WHERE r.session_id = p.session_id AND r.provider = p.provider_session_id) \
             ORDER BY s.created_at DESC LIMIT 1",
            crate::role::ORDINARY
        ))?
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

/// A new ordinary session's row; its first run launches on its first
/// prompt.
pub(crate) fn insert_session(
    tx: &Connection,
    session: SessionId,
    profile: &str,
    cwd: &str,
    harness: Harness,
    ask_approvals: bool,
    now: i64,
) -> rusqlite::Result<()> {
    let role = SessionRole::Ordinary {};
    insert_with_role(
        tx,
        (session, profile, cwd),
        role,
        harness,
        ask_approvals,
        now,
    )
}

/// [`insert_session`], for a session of any role.
pub(crate) fn insert_with_role(
    tx: &Connection,
    (session, profile, cwd): (SessionId, &str, &str),
    role: SessionRole,
    harness: Harness,
    ask_approvals: bool,
    now: i64,
) -> rusqlite::Result<()> {
    let (side_chat_of, automation_run) = match role {
        SessionRole::Ordinary {} => (None, false),
        SessionRole::SideChat { of } => (Some(of.to_string()), false),
        SessionRole::AutomationRun {} => (None, true),
    };
    tx.execute(
        "INSERT INTO sessions \
         (session_id, profile_id, cwd, current_run, created_at, harness, ask_approvals, \
          side_chat_of, automation_run) \
         VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8)",
        params![
            session.to_string(),
            profile,
            cwd,
            now,
            harness.as_str(),
            ask_approvals,
            side_chat_of,
            automation_run,
        ],
    )
    .map(drop)
}

/// A chat to make with its first prompt ([`create_chat`]).
pub(crate) struct NewChat<'a> {
    pub allocated: &'a Allocated,
    pub role: SessionRole,
    pub harness: Harness,
    /// Overrides a `mode` that bypasses approvals, as in [`start_mode`].
    pub ask_approvals: bool,
    pub mode: Option<AgentMode>,
    /// Already checked against the harness, as is `effort`.
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub prompt: FirstPrompt<'a>,
}

/// A chat's first prompt; `from` is who sent it, if the user didn't.
pub(crate) struct FirstPrompt<'a> {
    pub action_id: ActionId,
    pub text: &'a str,
    pub attachments: &'a [Attachment],
    pub from: Option<PromptSource>,
}

/// Makes a session with its settings and queues its first prompt. It gets
/// no tab. The caller publishes the session and pokes it once its
/// transaction commits.
pub(crate) fn create_chat(tx: &Connection, now: i64, chat: NewChat<'_>) -> rusqlite::Result<()> {
    let NewChat {
        allocated: (session, cwd, profile),
        role,
        harness,
        ask_approvals,
        mode,
        model,
        effort,
        prompt,
    } = chat;
    insert_with_role(
        tx,
        (*session, profile, cwd),
        role,
        harness,
        ask_approvals,
        now,
    )?;
    start_mode(tx, *session, harness, ask_approvals, mode)?;
    start_choices(tx, *session, model, effort, prompt.action_id)?;
    queue(
        tx,
        now,
        Prompt {
            action_id: prompt.action_id,
            session: &session.to_string(),
            text: prompt.text,
            attachments: prompt.attachments,
            mode: SendMode::Queue,
            from: prompt.from,
        },
    )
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
    let cwd = chasm_core::os::canonicalize(path).map_err(|_| Rejection::NotFound {})?;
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
pub(crate) fn fits(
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
    let current: Option<String> = crate::session_row::current_run(tx, session)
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

thread_local! {
    /// Who asked for the actions this thread runs, for the log.
    static CLIENT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Names who asks for the actions this thread runs from now on.
pub(crate) fn set_client(client: String) {
    CLIENT.with(|c| *c.borrow_mut() = Some(client));
}

/// Logs a line for each tab, pane or worktree selection a layout action
/// changed, with who asked for it, to trace selections that come back.
fn log_moves(
    action_id: ActionId,
    action: &LayoutAction,
    before: &crate::layout::Shown,
    after: &crate::layout::Shown,
) {
    let moves = before.moves(after);
    if moves.is_empty() {
        return;
    }
    let client = CLIENT
        .with(|c| c.borrow().clone())
        .unwrap_or_else(|| "chasmd".to_owned());
    let kind = format!("{action:?}");
    let kind = kind.split([' ', '{', '(']).next().unwrap_or_default();
    for line in moves {
        eprintln!("chasmd: layout {kind} {action_id} from {client}: {line}");
    }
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
        && crate::role::read(tx, &session.to_string())?.is_some_and(SessionRole::is_side_chat)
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
        | Action::MoveSession { .. }
        | Action::RecreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RemoveMergedWorktree { .. }
        | Action::RemoveAnyway { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::SkipWorktreeStep { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. }
        | Action::UnlockWorktree { .. }
        | Action::SetWorktreeBase { .. }
        | Action::RebaseWorktree { .. }
        | Action::Git { .. }
        | Action::MergeWorktree { .. }
        | Action::OpenProject { .. }
        | Action::CreateProject { .. }
        | Action::DismissRunaway { .. }
        | Action::StopProcesses { .. }
        | Action::StopJob { .. }
        | Action::AddAutomation { .. }
        | Action::ChangeAutomation { .. }
        | Action::PauseAutomation { .. }
        | Action::RunAutomation { .. }
        | Action::DeleteAutomation { .. }
        | Action::UndoDeleteAutomation { .. }
        | Action::MarkAutomationRunSeen { .. }
        | Action::MarkAutomationNoticesTold { .. }
        | Action::StopAutomationRun { .. }
        | Action::ReportAutomation { .. }
        | Action::Device(_)
        | Action::SetDefaultMode { .. }
        | Action::SetConfig { .. }
        | Action::AddProjectRoot { .. }
        | Action::RemoveProjectRoot { .. }
        | Action::StatusItem { .. }
        | Action::ArrangeStatusBar { .. }
        | Action::ReadReview { .. }
        | Action::RecheckHarnesses {}
        | Action::MoveProjectProfile { .. }
        | Action::AssignPlaceProfile { .. }
        | Action::LaunchRemote { .. }
        | Action::CancelLaunch { .. }
        | Action::Transfer { .. } => {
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
                if !matches!(
                    resource,
                    chasm_protocol::layout::PlaceResource::Agent { .. }
                ) || !st.runs.get(&key).is_some_and(|run| {
                    matches!(run.state, crate::ctl::RunState::Attached { .. })
                        && run.kind == Some(chasm_shim_protocol::ShimKind::Pty)
                }) {
                    return Ok(rejected(Rejection::NotPlaceable {}));
                }
            }
            let before = crate::layout::Shown::read(tx)?;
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
            if matches!(result, ActResult::Done { .. }) {
                log_moves(action_id, layout, &before, &crate::layout::Shown::read(tx)?);
            }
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
        | Action::StartTerminal { .. }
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
        Action::ListSidebarProject { project } => {
            if !crate::sidebar::reopen(tx, project)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::MoveSidebarProject { project, to } => {
            if !crate::sidebar::place(tx, project, to)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::RenameProject { project, name } => {
            let parsed = crate::project_name::ProjectName::from_action(name);
            match crate::project_name::set_in_tx(tx, project, &parsed)? {
                Ok(_) => done(),
                Err(reason) => rejected(reason),
            }
        }
        Action::SetProjectIcon { project, .. } => {
            let Prep::ProjectIcon(icon) = prepared.kind else {
                unreachable!("the icon prepared before deciding")
            };
            let kind: Option<String> = tx
                .query_row(
                    "SELECT kind FROM projects WHERE project_id = ?1",
                    [&project.0],
                    |r| r.get(0),
                )
                .optional()?;
            match kind.as_deref().map(crate::folder::kind_of) {
                None => rejected(Rejection::NotFound {}),
                Some(_) => {
                    let icon = match icon {
                        Ok(icon) => icon,
                        Err(reason) => return Ok(rejected(reason)),
                    };
                    let icon = (icon.as_ref())
                        .map(|icon| serde_json::to_string(icon).expect("an icon encodes"));
                    tx.execute(
                        "UPDATE projects SET icon = ?2 WHERE project_id = ?1",
                        params![project.0, icon],
                    )?;
                    done()
                }
            }
        }
        Action::MuteProject { project, muted } => {
            let found = tx.execute(
                "UPDATE projects SET muted = ?2 WHERE project_id = ?1",
                params![project.0, muted],
            )?;
            if found == 0 {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::HideEnvHint { project } => {
            let found = tx.execute(
                "UPDATE projects SET env_hint_hidden = 1 WHERE project_id = ?1",
                params![project.0],
            )?;
            if found == 0 {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::SetGithubLevel { project, level } => {
            if !crate::github_inbox::set_level(tx, project, *level)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::MarkGithubSeen { project, items } => {
            if !crate::github_inbox::is_project(tx, project)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            for item in items {
                crate::github_inbox::see(tx, project, item.number, item.involved)?;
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
        | Action::SendReview { .. }
        | Action::LeaveOutThreads { .. }
        | Action::LookedAtThreads { .. }
        | Action::Resend { .. }
        | Action::Discard { .. }
        | Action::EditQueued { .. }
        | Action::SetQueuedEdit { .. }
        | Action::SaveQueuedEdit { .. }
        | Action::CancelQueuedEdit { .. }
        | Action::SendQueuedNow { .. }
        | Action::RemoveQueued { .. }
        | Action::RestoreQueued { .. }
        | Action::MoveQueued { .. } => composer::decide(env, fx, prepared, action)?,
        Action::AddHeartbeat { .. } | Action::RemoveHeartbeat { .. } => {
            schedule::decide(env, fx, prepared, action)?
        }
        Action::AddWatch { .. }
        | Action::PauseWatch { .. }
        | Action::ResumeWatch { .. }
        | Action::StopWatch { .. } => watch::decide(env, fx, prepared, action)?,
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
        | Action::UndoSnooze { .. } => attention::decide(env, fx, prepared, action)?,
    })
}

/// Why `session` takes no prompt now, if it doesn't: it is archived, or a
/// run of it is being stopped, which a prompt would only wait behind. One
/// a rewind stops is waited behind: the session goes on in a new run
/// ([`composer::resume_mark`]), unless the stop fails.
fn fenced(tx: &Connection, session: &str) -> rusqlite::Result<Option<Rejection>> {
    if disposition::is_archived(tx, session)? {
        return Ok(Some(Rejection::Archived {}));
    }
    let Some(stop) = stop::pending(tx, session)? else {
        return Ok(None);
    };
    let waits = matches!(stop.state, chasm_protocol::StopState::Stopping {})
        && crate::rewind::stops(tx, session, stop.run)?;
    Ok((!waits).then_some(Rejection::StopPending {}))
}
