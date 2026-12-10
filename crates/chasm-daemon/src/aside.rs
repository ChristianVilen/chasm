//! Side questions (`/btw`): a question asked aside from a session, in a
//! fork of its conversation that belongs to no session.
//!
//! The fork is an agent process of the session's harness, started in the
//! session's directory on a copy of its conversation up to the last
//! finished reply ([`HarnessDriver::aside_argv`]): it has read-only tools,
//! never asks the user for anything, and keeps no session of its own
//! outside a scratch directory of chasmd's. Nothing of it is written to
//! `chasm.sqlite`, the projection cache or the session's files, so nothing
//! of it shows in the sidebar, History, search, the session's timeline,
//! attention or notifications; the session's agent is never written to.
//! What the user sees is [`AsideView`], published in the session's live
//! snapshot.
//!
//! A session has at most one aside. The process lives while the aside is
//! open, so follow-ups continue its conversation. Closing kills it; a
//! closed aside with an answer is kept as its view for [`UNDO`], to bring
//! back with the process, and discarded after, or when another question is
//! asked. chasmd's restart drops asides, and starts with its scratch
//! directory emptied.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use chasm_model::PromptContent;
use chasm_model::{
    ActionId, CanonicalEvent, Harness, ItemBody, ItemId, ItemKind, ItemStatus, RunEvidence,
    RunMapper, RunOutcome, RunSeq, ScopeId, TurnOutcome, TurnState,
};
use chasm_protocol::{
    ActResult, Action, AsideExchange, AsideStatus, AsideView, BusyReason, Rejection, ServerMsg,
};
use rusqlite::OptionalExtension;

use crate::Shared;
use crate::harness::{AsideLaunch, HarnessDriver, Reply};
use crate::publish::global::{Ack, GlobalMsg};
use crate::publish::out::Conn;
use crate::session::Engine;

/// How long a closed aside can be brought back; `CHASM_TEST_ASIDE_UNDO_MS`
/// shortens it for tests.
pub(crate) const UNDO: Duration = Duration::from_secs(10);
/// The longest line of the fork's output chasmd reads.
const MAX_LINE: u64 = 8 << 20;
/// The most of the fork's stderr kept, to say why it failed.
const STDERR_KEPT: usize = 2048;
/// How long, once the fork exited, its stderr is read to its end.
const STDERR_DRAIN: Duration = Duration::from_secs(1);
/// The scratch directory of the forks, under the channel's data directory.
const DIR: &str = "aside";

/// What the first question of an aside is prefixed with: the fork is the
/// session's agent, but not on its task.
const FRAME: &str = "This is a side question from the user, asked aside from your task. \
Answer it briefly from the conversation so far and by reading files. You can only read: \
change nothing and run nothing. Anything you were working on after the conversation \
above isn't part of it.\n\nQuestion: ";

/// The asides of a channel's sessions, by session.
#[derive(Default)]
pub(crate) struct Asides {
    slots: Mutex<HashMap<String, Slot>>,
    serial: AtomicU64,
}

#[derive(Default)]
struct Slot {
    open: Option<Open>,
    closed: Option<(Open, u64)>,
}

/// An aside, and its fork.
struct Open {
    /// Names the fork's process, which late output of an earlier one
    /// can't be taken for.
    id: u64,
    view: AsideView,
    /// The assistant texts of the last answer, by item.
    texts: Vec<(ItemId, String)>,
    fork: Fork,
    mapper: Arc<Mutex<Box<dyn RunMapper>>>,
    driver: &'static dyn HarnessDriver,
    /// Where the session's profile keeps the agent's files.
    harness_env: std::collections::BTreeMap<String, String>,
}

/// The fork's process, killed when this is dropped.
struct Fork {
    /// `None` once the process was waited for: its ID is no longer ours.
    pid: Arc<Mutex<Option<libc::pid_t>>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
}

impl Drop for Fork {
    fn drop(&mut self) {
        if let Some(pid) = *self.pid.lock().unwrap() {
            // SAFETY: the group is the fork's own, led by its process,
            // which isn't waited for while `pid` is set, so its ID is
            // no one else's.
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
        self.stdin.lock().unwrap().take();
    }
}

impl Asides {
    /// The session's open aside as the app shows it.
    pub fn view(&self, session: &str) -> Option<AsideView> {
        let slots = self.slots.lock().unwrap();
        slots.get(session)?.open.as_ref().map(|o| o.view.clone())
    }

    /// Drops the session's asides, open or closed, killing their forks.
    pub fn forget(&self, session: &str) {
        let slot = self.slots.lock().unwrap().remove(session);
        drop(slot);
    }
}

/// Empties the scratch directory: forks of an earlier chasmd are gone.
pub(crate) fn sweep(data_dir: &Path) {
    let _ = std::fs::remove_dir_all(data_dir.join(DIR));
}

/// Carries out an aside action and queues its `Ack`.
pub(crate) fn act(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    let result = match action {
        Action::AskAside { session, question } => ask(shared, action_id, *session, question),
        Action::CloseAside { session } => close(shared, *session),
        Action::UndoAside { session } => undo(shared, *session),
        _ => return,
    };
    let result = match result {
        Ok(()) => ActResult::Done {
            created: None,
            draft_rev: None,
        },
        Err(reason) => ActResult::Rejected { reason },
    };
    let session = match action {
        Action::AskAside { session, .. }
        | Action::CloseAside { session }
        | Action::UndoAside { session } => session.to_string(),
        _ => return,
    };
    let (done, queued) = mpsc::channel();
    let ack = Ack {
        conn: conn.clone(),
        msg: ServerMsg::Ack { action_id, result },
        done,
        disposition: None,
    };
    // Through the session's actor, which publishes the aside before it
    // passes the `Ack` on.
    let engine = shared.engine();
    if engine.exists(&session) {
        engine.acked(&session, ack);
    } else {
        shared.publish(GlobalMsg::Ack(ack));
    }
    let _ = queued.recv();
}

/// What the fork starts from.
struct Context {
    cwd: String,
    /// The session's profile, which the aside runs in.
    profile: crate::profile::Profile,
    harness: Harness,
    model: Option<String>,
    mid_turn: bool,
    /// The agent session it forks, and where in it; `None` before the
    /// session has a finished reply.
    provider: Option<String>,
    at: Option<String>,
}

fn context(shared: &Shared, session: chasm_model::SessionId) -> Result<Context, Rejection> {
    let id = session.to_string();
    let internal = |message: String| Rejection::Internal { message };
    let row: Option<(String, Option<String>)> = shared
        .db()
        .query_row(
            "SELECT cwd, model FROM sessions WHERE session_id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?;
    let (cwd, model) = row.ok_or(Rejection::NotFound {})?;
    if !Path::new(&cwd).is_dir() {
        return Err(Rejection::CannotFork {
            reason: format!("{cwd} is gone"),
        });
    }
    let harness =
        crate::harness::session_harness(&shared.db(), &id).map_err(|e| internal(e.to_string()))?;
    let live = shared.engine().live(&id).map_err(internal)?;
    let running = match &live.turn {
        TurnState::Running { turn, .. } => Some(*turn),
        TurnState::Idle {} => None,
    };
    let mid_turn = running.is_some() || !live.open_requests.is_empty();
    // The last reply of a turn that is over.
    let items = crate::fork::timeline(shared, &id)?;
    let finished = |item: &&chasm_model::Item| {
        item.scope == ScopeId::Main {}
            && item.status == ItemStatus::Complete
            && running.is_none_or(|r| item.turn != Some(r))
            && matches!(item.body, ItemBody::AssistantText { .. })
    };
    let last = items.iter().rfind(finished);
    let at = items
        .iter()
        .rfind(finished)
        .and_then(|item| match &item.body {
            ItemBody::AssistantText { resume_at, .. } => resume_at.clone(),
            _ => None,
        });
    // Claude resumes a whole session without a point to fork at, which
    // would include the turn that is running.
    let unanchored = harness == chasm_model::Harness::Claude && mid_turn && at.is_none();
    let provider = last
        .filter(|_| !unanchored)
        .and(live.provider_session.clone());
    let profile = crate::profile::of_session_now(shared, &id)
        .map_err(|reason| Rejection::HarnessUnavailable { harness, reason })?;
    Ok(Context {
        cwd,
        profile,
        harness,
        model: model.or(live.model.clone()),
        mid_turn,
        provider,
        at,
    })
}

/// The aside's question is still being answered.
fn busy() -> Rejection {
    Rejection::Busy {
        reason: BusyReason::Turn {},
    }
}

fn ask(
    shared: &Arc<Shared>,
    action: ActionId,
    session: chasm_model::SessionId,
    question: &str,
) -> Result<(), Rejection> {
    let key = session.to_string();
    let asides = shared.engine().asides().clone();
    {
        let mut slots = asides.slots.lock().unwrap();
        let slot = slots.entry(key.clone()).or_default();
        // A new question settles the undo of a closed aside.
        slot.closed = None;
        if let Some(open) = &mut slot.open {
            if open.view.busy() {
                return Err(busy());
            }
            return follow_up(open, action, question, false);
        }
    }
    let ctx = context(shared, session)?;
    let driver = crate::harness::startable(ctx.harness, &ctx.profile).map_err(Rejection::from)?;
    if !ctx.harness.caps().asides {
        return Err(Rejection::Unsupported {});
    }
    let engine = shared.engine();
    let id = asides.serial.fetch_add(1, Ordering::Relaxed) + 1;
    let dir = engine
        .paths()
        .data_dir
        .join(DIR)
        .join(format!("{}-{id}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| Rejection::Internal {
        message: format!("cannot create {}: {e}", dir.display()),
    })?;
    let started = start(driver, &ctx, &dir, Arc::downgrade(engine), key.clone(), id);
    let (fork, mapper) = match started {
        Ok(started) => started,
        Err(reason) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(Rejection::CannotFork { reason });
        }
    };
    let open = Open {
        id,
        view: AsideView {
            mid_turn: ctx.mid_turn,
            no_context: ctx.provider.is_none(),
            exchanges: Vec::new(),
        },
        texts: Vec::new(),
        fork,
        mapper,
        driver,
        harness_env: ctx.profile.harness_env(),
    };
    // In the slot before the first write, so no output of the fork
    // is early for it.
    let mut slots = asides.slots.lock().unwrap();
    let slot = slots.entry(key).or_default();
    if slot.open.is_some() {
        return Err(busy());
    }
    let open = slot.open.insert(open);
    if let Err(reason) = follow_up(open, action, question, true) {
        slot.open = None;
        return Err(reason);
    }
    Ok(())
}

/// Writes `question` to the fork and records it as asked.
fn follow_up(
    open: &mut Open,
    action: ActionId,
    question: &str,
    first: bool,
) -> Result<(), Rejection> {
    let text = if first {
        format!("{FRAME}{question}")
    } else {
        question.to_owned()
    };
    let bytes = open
        .driver
        .prompt(
            &format!("aside-{action}"),
            action,
            &[PromptContent::Text(text)],
            Some("aside"),
            &open.harness_env,
        )
        .ok_or_else(|| Rejection::CannotFork {
            reason: "the agent can't take a prompt".to_owned(),
        })?;
    let wrote = {
        let mut mapper = open.mapper.lock().unwrap();
        let mut stdin = open.fork.stdin.lock().unwrap();
        let wrote = match stdin.as_mut() {
            Some(pipe) => pipe.write_all(&bytes).and_then(|()| pipe.flush()).is_ok(),
            None => false,
        };
        if wrote {
            mapper.evidence(RunEvidence::In {
                req_id: 0,
                bytes: &bytes,
                at_ms: crate::now_ms(),
            });
        }
        wrote
    };
    if !wrote {
        return Err(Rejection::CannotFork {
            reason: "the side question's agent has ended".to_owned(),
        });
    }
    open.texts.clear();
    open.view.exchanges.push(AsideExchange {
        question: question.to_owned(),
        answer: String::new(),
        status: AsideStatus::Thinking {},
    });
    Ok(())
}

/// Starts the fork's process and the thread reading its output.
#[allow(clippy::type_complexity)]
fn start(
    driver: &'static dyn HarnessDriver,
    ctx: &Context,
    dir: &Path,
    engine: Weak<Engine>,
    session: String,
    id: u64,
) -> Result<(Fork, Arc<Mutex<Box<dyn RunMapper>>>), String> {
    let env = crate::launch::agent_env(&ctx.profile, driver, None)?;
    let argv = driver.aside_argv(
        &env,
        AsideLaunch {
            provider: ctx.provider.as_deref(),
            at: ctx.at.as_deref(),
            mid_turn: ctx.mid_turn,
            model: ctx.model.as_deref(),
            dir,
        },
    )?;
    let (program, args) = argv.split_first().ok_or("no command")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(&env)
        .current_dir(&ctx.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    // SAFETY: sigemptyset and sigprocmask are async-signal-safe. chasmd
    // blocks its stop signals for its signal thread; the agent gets none
    // blocked.
    unsafe {
        command.pre_exec(|| {
            let mut none = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
    let mut child = chasm_core::spawn::spawn(&mut command)
        .map_err(|e| format!("cannot start {program}: {e}"))?;
    let pid = Arc::new(Mutex::new(Some(child.id() as libc::pid_t)));
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let mapper: Arc<Mutex<Box<dyn RunMapper>>> = Arc::new(Mutex::new(driver.mapper(RunSeq(1))));
    let fork = Fork {
        pid: pid.clone(),
        stdin,
    };
    let tail = Arc::new(Mutex::new(Vec::<u8>::new()));
    let kept = tail.clone();
    let (stderr_read, stderr_over) = mpsc::channel::<()>();
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = stderr.read(&mut buf) {
            let mut kept = kept.lock().unwrap();
            kept.extend_from_slice(&buf[..n]);
            if kept.len() > STDERR_KEPT {
                let over = kept.len() - STDERR_KEPT;
                kept.drain(..over);
            }
        }
        drop(stderr_read);
    });
    let reading = Reading {
        engine,
        session,
        id,
        driver,
        mapper: mapper.clone(),
        dir: dir.to_owned(),
    };
    thread::spawn(move || {
        reading.run(stdout);
        // Nothing more can be answered once its output is over, so a
        // process that outlives it is ended; it may be waited for only
        // once `Fork` can no longer signal its ID.
        if let Some(pid) = pid.lock().unwrap().take() {
            // SAFETY: the group is the fork's own, led by its process,
            // which isn't waited for until after this.
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
        let _ = child.wait();
        // What it said last may still be in the pipe. A process it left
        // may hold the pipe open: waited for a while only.
        let _ = stderr_over.recv_timeout(STDERR_DRAIN);
        let said = String::from_utf8_lossy(&tail.lock().unwrap())
            .trim()
            .to_owned();
        reading.ended(said);
        let _ = std::fs::remove_dir_all(&reading.dir);
    });
    Ok((fork, mapper))
}

/// What the thread reading a fork's output works on.
struct Reading {
    engine: Weak<Engine>,
    session: String,
    id: u64,
    driver: &'static dyn HarnessDriver,
    mapper: Arc<Mutex<Box<dyn RunMapper>>>,
    dir: PathBuf,
}

impl Reading {
    fn run(&self, stdout: std::process::ChildStdout) {
        let mut stdout = BufReader::new(stdout);
        let mut offset = 0u64;
        loop {
            let mut line = Vec::new();
            match (&mut stdout).take(MAX_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    if !line.ends_with(b"\n") && n as u64 == MAX_LINE {
                        return;
                    }
                }
            }
            let events = self.mapper.lock().unwrap().evidence(RunEvidence::Out {
                offset,
                line: &line,
                at_ms: crate::now_ms(),
            });
            offset += line.len() as u64;
            self.apply(events);
        }
    }

    /// The fork's process ended: an answer still being given failed.
    fn ended(&self, said: String) {
        let events = self.mapper.lock().unwrap().end(RunOutcome::Exited {
            status: None,
            signal: None,
        });
        self.apply(events);
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        let mut changed = false;
        {
            let mut slots = engine.asides().slots.lock().unwrap();
            if let Some(open) = slots
                .get_mut(&self.session)
                .and_then(|s| s.open.as_mut())
                .filter(|o| o.id == self.id)
                && let Some(last) = open.view.exchanges.last_mut()
                && matches!(last.status, AsideStatus::Thinking {})
            {
                let message = match said.is_empty() {
                    true => "the agent ended without an answer".to_owned(),
                    false => said,
                };
                last.status = AsideStatus::Failed { message };
                changed = true;
            }
        }
        if changed {
            engine.aside_changed(&self.session);
        }
    }

    fn apply(&self, events: Vec<CanonicalEvent>) {
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        let mut changed = false;
        let mut refuse = Vec::new();
        // This fork's own stdin, whatever fork the session has by the time
        // it is written to.
        let stdin = {
            let mut slots = engine.asides().slots.lock().unwrap();
            let slot = slots.entry(self.session.clone()).or_default();
            // The open aside, or the closed one the fork belongs to.
            let open = match (&mut slot.open, &mut slot.closed) {
                (Some(open), _) if open.id == self.id => open,
                (_, Some((open, _))) if open.id == self.id => open,
                _ => return,
            };
            for event in events {
                changed |= take(open, event, &mut refuse);
            }
            open.fork.stdin.clone()
        };
        for (provider, req) in refuse {
            // A fork asks for nothing: what it asks is refused.
            if let Some(bytes) = self.driver.reply(&provider, &req, Reply::Refuse)
                && let Some(pipe) = stdin.lock().unwrap().as_mut()
            {
                let _ = pipe.write_all(&bytes).and_then(|()| pipe.flush());
            }
        }
        if changed {
            engine.aside_changed(&self.session);
        }
    }
}

/// Applies one event of the fork's agent to `open`; whether its view
/// changed.
fn take(
    open: &mut Open,
    event: CanonicalEvent,
    refuse: &mut Vec<(String, chasm_model::Request)>,
) -> bool {
    let Some(last) = open.view.exchanges.last_mut() else {
        return false;
    };
    if !matches!(last.status, AsideStatus::Thinking {}) {
        return false;
    }
    match event {
        CanonicalEvent::ItemStarted {
            id,
            kind: ItemKind::AssistantText {},
            scope: ScopeId::Main {},
            ..
        } => {
            open.texts.push((id, String::new()));
            false
        }
        CanonicalEvent::ItemDelta {
            id,
            delta: chasm_model::Delta::Text { text },
        } => match open.texts.iter_mut().find(|(i, _)| *i == id) {
            // What is past the cut is never shown, nor kept.
            Some(_) if last.answer.len() >= ANSWER_BYTES => false,
            Some((_, kept)) => {
                kept.push_str(&text);
                last.answer = joined(&open.texts);
                true
            }
            None => false,
        },
        CanonicalEvent::ItemCompleted { item } => {
            let ItemBody::AssistantText { text, .. } = item.body else {
                return false;
            };
            if item.scope != (ScopeId::Main {}) {
                return false;
            }
            match open.texts.iter_mut().find(|(i, _)| *i == item.id) {
                Some((_, kept)) => *kept = text,
                None => open.texts.push((item.id, text)),
            }
            last.answer = joined(&open.texts);
            true
        }
        CanonicalEvent::RequestOpened { id, req } => {
            refuse.push((id.provider, req));
            false
        }
        CanonicalEvent::TurnEnded { outcome, .. } => {
            last.status = match outcome {
                TurnOutcome::Completed {} => AsideStatus::Answered {},
                TurnOutcome::Interrupted {} => AsideStatus::Failed {
                    message: "the side question was interrupted".to_owned(),
                },
                TurnOutcome::Error { message } => AsideStatus::Failed { message },
                TurnOutcome::SignedOut {} => AsideStatus::Failed {
                    message: "the agent is signed out".to_owned(),
                },
            };
            true
        }
        _ => false,
    }
}

/// The most of an answer that is kept and published, in bytes: the live
/// snapshot carries it whole with every change.
pub(crate) const ANSWER_BYTES: usize = 64 * 1024;
/// What an answer cut at [`ANSWER_BYTES`] ends with.
const CUT: &str = "\n\n…";

/// The texts of an answer, joined and cut to [`ANSWER_BYTES`].
fn joined(texts: &[(ItemId, String)]) -> String {
    let mut answer = whole(texts);
    if answer.len() > ANSWER_BYTES {
        let mut end = ANSWER_BYTES;
        while !answer.is_char_boundary(end) {
            end -= 1;
        }
        answer.truncate(end);
        answer.push_str(CUT);
    }
    answer
}

fn whole(texts: &[(ItemId, String)]) -> String {
    let parts: Vec<&str> = texts
        .iter()
        .map(|(_, t)| t.trim())
        .filter(|t| !t.is_empty())
        .collect();
    parts.join("\n\n")
}

fn close(shared: &Arc<Shared>, session: chasm_model::SessionId) -> Result<(), Rejection> {
    let engine = shared.engine();
    let key = session.to_string();
    let mut slots = engine.asides().slots.lock().unwrap();
    let Some(open) = slots.get_mut(&key).and_then(|s| s.open.take()) else {
        return Ok(());
    };
    // An aside with an answer, and nothing still being answered, can be
    // brought back with its process.
    let answered = open
        .view
        .exchanges
        .iter()
        .any(|x| matches!(x.status, AsideStatus::Answered {}));
    if !answered || open.view.busy() {
        slots.remove(&key);
        return Ok(());
    }
    let token = engine.asides().serial.fetch_add(1, Ordering::Relaxed) + 1;
    if let Some(slot) = slots.get_mut(&key) {
        slot.closed = Some((open, token));
    }
    drop(slots);
    let (engine, key) = (Arc::downgrade(engine), key);
    thread::spawn(move || {
        thread::sleep(crate::test_time::or_env("CHASM_TEST_ASIDE_UNDO_MS", UNDO));
        if let Some(engine) = engine.upgrade() {
            expire(&engine, &key, token);
        }
    });
    Ok(())
}

/// Drops the closed aside of `session` that `token` names.
pub(crate) fn expire(engine: &Engine, session: &str, token: u64) {
    let mut slots = engine.asides().slots.lock().unwrap();
    let Some(slot) = slots.get_mut(session) else {
        return;
    };
    if slot.closed.as_ref().is_some_and(|(_, t)| *t == token) {
        slot.closed = None;
    }
    if slot.open.is_none() && slot.closed.is_none() {
        slots.remove(session);
    }
}

fn undo(shared: &Arc<Shared>, session: chasm_model::SessionId) -> Result<(), Rejection> {
    let mut slots = shared.engine().asides().slots.lock().unwrap();
    let slot = slots.get_mut(&session.to_string());
    match slot {
        Some(slot) if slot.open.is_none() && slot.closed.is_some() => {
            slot.open = slot.closed.take().map(|(open, _)| open);
            Ok(())
        }
        _ => Err(Rejection::Expired {}),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn an_answer_is_cut_at_a_char_boundary_and_marked() {
        let id = |n: u8| ItemId::user(&format!("item-{n}"));
        let short = [(id(1), " a ".to_owned()), (id(2), "b".to_owned())];
        assert_eq!(joined(&short), "a\n\nb");
        // A multi-byte char straddling the cut isn't split.
        let long = "é".repeat(ANSWER_BYTES);
        let cut = joined(&[(id(1), long)]);
        assert!(cut.ends_with(CUT));
        assert!(cut.len() <= ANSWER_BYTES + CUT.len());
        assert!(cut.starts_with('é'));
    }

    /// A harness that says it answers side questions can start the fork.
    #[test]
    fn the_harnesses_that_answer_side_questions_start_a_fork() {
        let env = BTreeMap::new();
        let launch = AsideLaunch {
            provider: None,
            at: None,
            mid_turn: false,
            model: None,
            dir: Path::new("/nonexistent"),
        };
        for harness in Harness::ALL {
            let Ok(driver) = crate::harness::driver(harness) else {
                continue;
            };
            let refused = driver
                .aside_argv(&env, launch)
                .is_err_and(|e| e.contains("can't answer side questions"));
            assert_eq!(refused, !harness.caps().asides, "{harness:?}");
        }
    }
}
