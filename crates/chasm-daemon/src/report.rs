//! Reports to agents on the turns of other agents they prompted.
//!
//! A prompt one agent sends another (`chasm agent send`, a prompt from
//! [`PromptSource::Agent`]) joins a turn of the receiver. When that turn
//! ends, chasm tells the sender with a prompt of its own
//! ([`ChasmSource::Report`]) carrying the receiver's last reply: steered
//! into the sender's running turn, or starting one. So a coordinator learns
//! what its workers did without waiting inside its turn or polling, and a
//! worker answers by ending its turn instead of sending a message back.
//! A turn that stops to wait on the user is reported once for each request
//! it waits on; a turn the user or an agent interrupted is not reported.
//! The user's own prompts, and chasm's, are reported to nobody.
//!
//! A turn's prompts are those its user messages carry: the one that
//! started it and any steered into it, as the receiver's items show them.
//! The session's actor works out what it owes ([`owed`]) whenever its
//! latest ended turn, open requests or senders change. A thread sends it
//! ([`spawn`]): in the transaction that queues a report, `reports` records
//! each prompt and request reported on, so none is reported twice, however
//! often the actor offers it again or chasmd restarts. Only a turn that
//! ended in the last [`RECENT`] is reported, so a chasmd that replays old
//! runs doesn't report what was long since read.
//!
//! A worker that merges its worktree is stopped by the worktree's removal,
//! so its turn ends interrupted and reports nothing. Instead, the merge
//! itself is reported to the parent of the agent that asked for it
//! ([`merged`]) once the removal that follows it ends ([`removed`]), or
//! after [`REMOVAL_WAIT`] without one. A refused merge isn't: the worker
//! is still running, and its turn-end report says how it dealt with it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use chasm_model::reducer::{ItemChange, ItemSeq};
use chasm_model::{
    ActionId, ChasmSource, ItemBody, LiveState, PromptSource, Request, ScopeId, SessionId, TurnId,
    TurnOutcome, TurnState,
};
use chasm_protocol::{ActResult, Created, Rejection, RemovedBranch, SendMode};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::Shared;

/// How long after a turn ended it is still reported.
pub const RECENT: Duration = Duration::from_secs(10 * 60);

/// The most of a reply a report carries, in bytes; the rest is left to
/// `chasm agent read`.
pub const MAX_REPLY: usize = 4096;

/// The reportable parts of one logical turn, checkpointed with the
/// projection. A steer advances the turn ID without starting a new group.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Turn {
    first: Option<TurnId>,
    prompts: Vec<(ActionId, SessionId)>,
    reply: Option<(ItemSeq, String)>,
}

impl Turn {
    pub fn start(&mut self, turn: TurnId) {
        *self = Self {
            first: Some(turn),
            ..Self::default()
        };
    }

    pub fn prompt_count(&self) -> usize {
        self.prompts.len()
    }

    pub fn record(&mut self, change: &ItemChange) {
        let ItemChange::Upsert { seq, item } = change else {
            return;
        };
        let (Some(first), Some(turn)) = (self.first, item.turn) else {
            return;
        };
        if turn.run != first.run || turn < first || item.scope != (ScopeId::Main {}) {
            return;
        }
        match &item.body {
            ItemBody::UserMessage {
                action: Some(action),
                source:
                    Some(PromptSource::Agent {
                        session,
                        no_report: false,
                    }),
                ..
            } => self.prompts.push((*action, *session)),
            ItemBody::AssistantText { text, .. }
                if self.reply.as_ref().is_none_or(|(last, _)| seq >= last) =>
            {
                let text = text.trim();
                if !text.is_empty() {
                    // Keep enough for cut() to tell when to add the read command.
                    let end = text.ceil_char_boundary(MAX_REPLY + 1);
                    self.reply = Some((*seq, text[..end].to_owned()));
                }
            }
            _ => {}
        }
    }
}

/// What the actor of the session `session` owes the agents that prompted
/// it.
#[derive(Clone, Debug, PartialEq)]
pub struct Owed {
    pub session: SessionId,
    pub what: What,
    /// The prompts from agents it reports on: each one's action and
    /// sender.
    pub prompts: Vec<(ActionId, SessionId)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// The turn ended: its outcome and the agent's last words in it.
    Ended {
        outcome: TurnOutcome,
        reply: Option<String>,
    },
    /// The turn waits on the user for a request: its key and what it
    /// asks.
    Waits { request: String, asks: String },
}

/// Reports of the latest ended turn or each request the session waits on.
pub(crate) fn owed(session: SessionId, live: &LiveState, turn: &Turn, now_ms: i64) -> Vec<Owed> {
    if live.last_turn_end.is_none() && live.open_requests.is_empty() {
        return Vec::new();
    }
    let prompts: Vec<_> = turn
        .prompts
        .iter()
        .copied()
        .filter(|(_, from)| *from != session)
        .collect();
    if prompts.is_empty() {
        return Vec::new();
    }
    if let Some(end) = &live.last_turn_end
        && now_ms.saturating_sub(end.at_ms) < RECENT.as_millis() as i64
    {
        return vec![Owed {
            session,
            what: What::Ended {
                outcome: end.outcome.clone(),
                reply: turn.reply.as_ref().map(|(_, text)| text.clone()),
            },
            prompts,
        }];
    }
    let mut owed = Vec::new();
    if matches!(live.turn, TurnState::Running { .. }) {
        for open in &live.open_requests {
            owed.push(Owed {
                session,
                what: What::Waits {
                    request: format!("{}:{}", open.id.run.0, open.id.provider),
                    asks: asks(&open.req),
                },
                prompts: prompts.clone(),
            });
        }
    }
    owed
}

/// What a request asks of the user, in a few words.
fn asks(req: &Request) -> String {
    match req {
        Request::Approval { tool, .. } => format!("approval to run {tool}"),
        Request::Question { questions } => match questions.as_slice() {
            [one] => format!("an answer: {}", one.question),
            _ => format!("answers to {} questions", questions.len()),
        },
        Request::Interactive {} | Request::Unsupported { .. } => "the user".to_owned(),
    }
}

/// The key `reports` records a prompt reported on under.
fn key(what: &What, action: ActionId) -> String {
    match what {
        What::Ended { .. } => format!("end:{action}"),
        What::Waits { request, .. } => format!("request:{request}:{action}"),
    }
}

/// The report on `what` of the agent named `name`, whose session ID
/// starts with `id`; `None` for one not reported.
pub fn text(what: &What, name: &str, id: &str) -> Option<String> {
    let read = format!("chasm agent read {id}");
    Some(match what {
        What::Ended {
            outcome: TurnOutcome::Interrupted {},
            ..
        } => return None,
        What::Ended {
            outcome: TurnOutcome::Completed {},
            reply,
        } => {
            let reply = match reply {
                Some(reply) => cut(reply, &read),
                None => format!("It said nothing. Look with: {read}"),
            };
            format!("[Agent {name} finished its turn, sent through chasm.]\n\n{reply}")
        }
        What::Ended {
            outcome: TurnOutcome::Error { message },
            ..
        } => format!(
            "[Agent {name}'s turn failed, sent through chasm.]\n\n{message}\n\nLook with: {read}"
        ),
        What::Ended {
            outcome: TurnOutcome::SignedOut {},
            ..
        } => format!(
            "[Agent {name}'s turn failed, sent through chasm.]\n\n\
             Its agent is signed out and can't run until the user signs in again."
        ),
        What::Waits { asks, .. } => format!(
            "[Agent {name} needs you, sent through chasm.]\n\n\
             It waits on {asks}. Look with: {read}"
        ),
    })
}

/// `reply`, cut to [`MAX_REPLY`] bytes at a character boundary with a
/// pointer to the rest.
fn cut(reply: &str, read: &str) -> String {
    if reply.len() <= MAX_REPLY {
        return reply.to_owned();
    }
    let mut end = MAX_REPLY;
    while !reply.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…\n\n(cut short; the rest: {read})", &reply[..end])
}

/// How long a merge's report waits for the removal its caller said
/// follows; past it, it reports the merge alone.
pub const REMOVAL_WAIT: Duration = Duration::from_secs(60);

/// A merge whose report waits for its worktree's removal.
struct Pending {
    /// The merge action, which keys its report.
    action: ActionId,
    /// The agent that asked for it, and that agent's parent.
    worker: SessionId,
    parent: SessionId,
    /// What the report calls the worker.
    name: String,
    /// The report's text so far: what the merge did.
    merged: String,
}

/// The merges waiting on their worktrees' removals, by worktree.
#[derive(Default)]
pub(crate) struct Merges(Mutex<HashMap<PathBuf, Pending>>);

/// The worktree at `path`, as both a merge and a removal name it.
fn checkout(path: &Path) -> PathBuf {
    chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// A merge of a worktree, to report.
pub(crate) struct Merge<'a> {
    pub action: ActionId,
    /// The worktree's.
    pub path: &'a Path,
    /// The agent that asked for it.
    pub from: Option<SessionId>,
    /// Its caller removes the worktree next.
    pub remove: bool,
    /// The target's commit after a merge done.
    pub head: Option<&'a str>,
}

/// Reports `merge`, if `result` says it was done, to the parent of the
/// agent that asked for it, if it has one. With `remove`, the report waits
/// for the removal.
pub(crate) fn merged(shared: &Arc<Shared>, merge: Merge<'_>, result: &ActResult) {
    let Merge {
        action,
        path,
        from,
        remove,
        head,
    } = merge;
    let Some(worker) = from else {
        return;
    };
    let ActResult::Done {
        created:
            Some(Created::Merged {
                branch,
                into,
                moved,
                commits,
                ..
            }),
        ..
    } = result
    else {
        return;
    };
    let Some(parent) = parent_of(shared, worker) else {
        return;
    };
    let name = name_of(path);
    let head = head.unwrap_or_default();
    let at = head.get(..7).unwrap_or(head);
    let merged = match (moved, commits) {
        (false, _) => format!("{name}'s branch {branch} is in {into} already, at {at}"),
        (true, Some(n)) => format!(
            "{name} merged into {into} at {at} ({n} commit{})",
            if *n == 1 { "" } else { "s" }
        ),
        (true, None) => format!("{name} merged into {into} at {at}"),
    };
    let pending = Pending {
        action,
        worker,
        parent,
        name,
        merged,
    };
    if !remove {
        return send_merge(shared, pending, "its worktree stays");
    }
    let key = checkout(path);
    shared.merges.0.lock().unwrap().insert(key.clone(), pending);
    let weak = Arc::downgrade(shared);
    let _ = thread::Builder::new()
        .name("chasmd-merge-report".into())
        .spawn(move || {
            thread::sleep(REMOVAL_WAIT);
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let mut merges = shared.merges.0.lock().unwrap();
            if merges.get(&key).is_some_and(|p| p.action == action) {
                let pending = merges.remove(&key).expect("present");
                drop(merges);
                send_merge(&shared, pending, "its worktree wasn't removed");
            }
        });
}

/// Completes the report of a merge waiting on the removal of the worktree
/// at `path`, which ended with `result`.
pub(crate) fn removed(shared: &Arc<Shared>, path: &Path, result: &ActResult) {
    let Some(pending) = shared.merges.0.lock().unwrap().remove(&checkout(path)) else {
        return;
    };
    let how = match result {
        ActResult::Done {
            created: Some(Created::Removed {
                snapshot, branch, ..
            }),
            ..
        } => {
            let branch = match branch {
                RemovedBranch::NotDeleted { name, reason } => {
                    format!("; its branch {name} wasn't deleted: {reason}")
                }
                _ => String::new(),
            };
            format!("worktree removed (restore it with: chasm worktree restore {snapshot}){branch}")
        }
        ActResult::Done { .. } => "worktree removed".to_owned(),
        ActResult::Rejected { reason } => {
            format!("its worktree wasn't removed: {}", refusal(reason))
        }
    };
    send_merge(shared, pending, &how);
}

/// Sends `pending`'s report, `how` saying what became of the worktree.
fn send_merge(shared: &Arc<Shared>, pending: Pending, how: &str) {
    let text = format!(
        "[Agent {} merged its worktree, sent through chasm.]\n\n{}; {how}.",
        pending.name, pending.merged
    );
    send_later(shared, pending.action, pending.worker, pending.parent, text);
}

/// Sends `text`, the report of the merge `action`, to `parent` on a thread
/// of its own, so the action's caller isn't kept waiting.
fn send_later(
    shared: &Arc<Shared>,
    action: ActionId,
    worker: SessionId,
    parent: SessionId,
    text: String,
) {
    let shared = shared.clone();
    let _ = thread::Builder::new()
        .name("chasmd-merge-report".into())
        .spawn(move || {
            let key = format!("merge:{action}");
            if let Err(e) = send_one(&shared, worker, parent, &[key], Some(&text)) {
                eprintln!("chasmd: session {worker}: cannot report its merge: {e}");
            }
        });
}

/// The agent that started `session`, if one did.
fn parent_of(shared: &Shared, session: SessionId) -> Option<SessionId> {
    let parent: Option<String> = shared
        .db()
        .query_row(
            "SELECT parent_session FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .optional()
        .ok()??;
    parent?.parse().ok()
}

/// What a report calls the agent of the worktree at `path`.
fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Why chasmd refused a merge or removal, in a line.
fn refusal(reason: &Rejection) -> String {
    match reason {
        Rejection::WorktreeFailed(f) => f.message.clone(),
        Rejection::WorktreeChanged { changes, .. } => {
            format!("it changed since it was checked: {}", changes.join(", "))
        }
        Rejection::Busy { .. } => "an agent there is working".to_owned(),
        Rejection::WorktreeBusy {} => "another worktree operation runs there".to_owned(),
        other => format!("{other:?}"),
    }
}

/// Starts the thread that sends what actors find owed, sent to `rx`.
pub(crate) fn spawn(shared: Weak<Shared>, rx: Receiver<Owed>) {
    let _ = thread::Builder::new()
        .name("chasmd-reports".into())
        .spawn(move || {
            while let Ok(owed) = rx.recv() {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if let Err(e) = send(&shared, &owed) {
                    eprintln!("chasmd: session {}: cannot report: {e}", owed.session);
                }
            }
        });
}

/// Sends each sender `owed` names its report, unless it had it already.
fn send(shared: &Arc<Shared>, owed: &Owed) -> Result<(), String> {
    let mut senders: BTreeMap<SessionId, Vec<String>> = BTreeMap::new();
    for (action, from) in &owed.prompts {
        senders
            .entry(*from)
            .or_default()
            .push(key(&owed.what, *action));
    }
    let session = owed.session.to_string();
    let cwd: Option<String> = shared
        .db()
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [&session],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(cwd) = cwd else {
        return Ok(());
    };
    let name = std::path::Path::new(&cwd)
        .file_name()
        .map_or_else(|| session.clone(), |n| n.to_string_lossy().into_owned());
    let text = text(&owed.what, &name, &session[..10.min(session.len())]);
    for (to, keys) in senders {
        send_one(shared, owed.session, to, &keys, text.as_deref())?;
    }
    Ok(())
}

/// Records `keys` reported to `to` and, with `text`, queues it for `to`:
/// none if every key was reported already.
fn send_one(
    shared: &Arc<Shared>,
    session: SessionId,
    to: SessionId,
    keys: &[String],
    text: Option<&str>,
) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let to_id = to.to_string();
    // Read first: the session's actor answers, which mustn't wait on the
    // transaction below.
    let live = match text {
        Some(_) => match shared.engine().live(&to_id) {
            Ok(live) => Some(live),
            Err(e) => {
                eprintln!("chasmd: session {session}: cannot report to {to}: {e}");
                None
            }
        },
        None => None,
    };
    let now = crate::now_ms();
    let queued = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let mut fresh = false;
        for key in keys {
            fresh |= tx
                .execute(
                    "INSERT OR IGNORE INTO reports (key, session_id, at_ms) VALUES (?1, ?2, ?3)",
                    params![key, session.to_string(), now],
                )
                .map_err(sql)?
                > 0;
        }
        if !fresh {
            return Ok(());
        }
        let queued = match (text, &live) {
            (Some(text), Some(live)) => {
                let source = PromptSource::Chasm {
                    reason: ChasmSource::Report { session },
                };
                let queued = crate::command::queue_system_prompt(
                    &tx,
                    &shared.settings.config(),
                    &shared.paths,
                    live,
                    now,
                    crate::command::SystemPrompt {
                        session: to,
                        action_id: ActionId(ulid::Ulid::generate()),
                        text,
                        source: &source,
                        mode: SendMode::Steer,
                    },
                )
                .map_err(sql)?;
                if let Err(reason) = &queued {
                    // Archived, stopping or unable to run: the report is
                    // dropped, as the user's prompt would be refused.
                    eprintln!("chasmd: session {session}: not reported to {to}: {reason:?}");
                }
                queued.is_ok()
            }
            _ => false,
        };
        tx.commit().map_err(sql)?;
        queued
    };
    if queued {
        eprintln!("chasmd: session {session}: reported to {to}");
        shared.poke(&to_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chasm_model::{Item, ItemId, ItemStatus, OpenRequest, RequestId, RunSeq, TurnEnd, TurnId};

    use super::*;

    const ME: &str = "01M9JANFQKREJR4NTC1E4RA3QT";
    const BOSS: &str = "01M9JABEMG9Y039PAYAPSHKQ57";
    const NOW: i64 = 10_000_000;

    fn turn(n: u32) -> TurnId {
        TurnId { run: RunSeq(1), n }
    }

    fn action(n: u8) -> ActionId {
        format!("01JF00000000000000000000{n:02}").parse().unwrap()
    }

    fn prompt(n: u8, t: u32, at_ms: i64, source: Option<PromptSource>) -> Item {
        Item {
            id: ItemId::for_action(action(n)),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn(t)),
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::UserMessage {
                text: format!("prompt {n}"),
                action: Some(action(n)),
                attachments: Vec::new(),
                source,
                steers: None,
            },
        }
    }

    fn reply(t: u32, at_ms: i64, text: &str) -> Item {
        Item {
            id: ItemId::user(&format!("a{t}-{at_ms}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn(t)),
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::AssistantText {
                text: text.into(),
                resume_at: None,
            },
        }
    }

    fn boss() -> Option<PromptSource> {
        Some(PromptSource::Agent {
            session: BOSS.parse().unwrap(),
            no_report: false,
        })
    }

    fn ended(t: u32, at_ms: i64, outcome: TurnOutcome) -> LiveState {
        LiveState {
            last_turn: Some(turn(t)),
            last_turn_end: Some(TurnEnd {
                turn: turn(t),
                outcome,
                since_ms: at_ms - 100,
                at_ms,
            }),
            ..LiveState::default()
        }
    }

    fn me() -> SessionId {
        ME.parse().unwrap()
    }

    fn reports(live: &LiveState, first: u32, items: &[Item]) -> Vec<Owed> {
        let mut group = Turn::default();
        group.start(turn(first));
        for (n, item) in items.iter().enumerate() {
            group.record(&ItemChange::Upsert {
                seq: ItemSeq(n as u64),
                item: item.clone(),
            });
        }
        owed(me(), live, &group, NOW)
    }

    #[test]
    fn codex_steers_share_a_report_across_checkpoints_but_new_turns_do_not() {
        use crate::projector::Projector;
        use chasm_model::{CanonicalEvent, Harness, RunEvidence};

        let driver = crate::harness::driver(Harness::Codex);
        let mut p = Projector::new(driver);
        p.begin_run(RunSeq(1));
        let input = |n, method: &str| {
            serde_json::json!({
                "id": n, "method": method, "params": {"clientUserMessageId": action(n)}
            })
            .to_string()
        };
        let send = |p: &mut Projector, n: u8, method: &str, from: Option<PromptSource>| {
            p.input(
                n.into(),
                input(n, method).as_bytes(),
                NOW,
                n.into(),
                &mut |event, _| {
                    if let CanonicalEvent::ItemCompleted { item } = event
                        && let ItemBody::UserMessage { source, .. } = &mut item.body
                    {
                        *source = from.clone();
                    }
                },
            );
        };
        let finish = |p: &mut Projector| {
            let line = br#"{"method":"turn/completed","params":{"turn":{"status":"completed"}}}"#;
            p.line(p.cursor().offset, line, NOW, None, &mut |_, _| {});
            owed(me(), p.live(), p.report(), NOW)
        };
        send(&mut p, 1, "turn/start", boss());
        send(&mut p, 2, "turn/steer", None);
        p = Projector::restore(driver, &p.checkpoint()).unwrap();
        for (n, method) in [(1, "turn/start"), (2, "turn/steer")] {
            p.warm(RunEvidence::In {
                req_id: n.into(),
                bytes: input(n, method).as_bytes(),
                at_ms: NOW,
            });
        }
        let other = "01JF0000000000000000000000".parse().unwrap();
        send(
            &mut p,
            3,
            "turn/steer",
            Some(PromptSource::Agent {
                session: other,
                no_report: false,
            }),
        );
        send(
            &mut p,
            4,
            "turn/steer",
            Some(PromptSource::Chasm {
                reason: ChasmSource::Report { session: other },
            }),
        );
        let reports = finish(&mut p);
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].prompts,
            [(action(1), BOSS.parse().unwrap()), (action(3), other)]
        );
        let restored = Projector::restore(driver, &p.checkpoint()).unwrap();
        assert_eq!(owed(me(), restored.live(), restored.report(), NOW), reports);

        send(&mut p, 5, "turn/start", None);
        assert!(finish(&mut p).is_empty());
        send(&mut p, 6, "turn/start", boss());
        p.begin_run(RunSeq(2));
        send(&mut p, 7, "turn/start", None);
        assert!(finish(&mut p).is_empty());
    }

    /// A turn only the user prompted, or one long since ended, owes
    /// nothing.
    #[test]
    fn nothing_is_owed_for_the_user_s_turn_or_an_old_one() {
        let at = NOW - 1000;
        let items = [prompt(1, 1, at - 10, None), reply(1, at - 5, "hi")];
        let live = ended(1, at, TurnOutcome::Completed {});
        assert!(reports(&live, 1, &items).is_empty());
        let items = [prompt(1, 1, 5, boss())];
        let live = ended(1, 10, TurnOutcome::Completed {});
        assert!(reports(&live, 1, &items).is_empty());
    }

    #[test]
    fn a_prompt_sent_without_a_report_is_owed_nothing() {
        let quiet = Some(PromptSource::Agent {
            session: BOSS.parse().unwrap(),
            no_report: true,
        });
        let live = ended(1, NOW, TurnOutcome::Completed {});
        let items = [
            prompt(1, 1, NOW - 10, quiet.clone()),
            reply(1, NOW - 5, "ok"),
        ];
        assert!(reports(&live, 1, &items).is_empty());
        let items = [
            prompt(1, 1, NOW - 10, quiet),
            prompt(2, 1, NOW - 9, boss()),
            reply(1, NOW - 5, "ok"),
        ];
        let owed = reports(&live, 1, &items);
        assert_eq!(owed.len(), 1);
    }

    #[test]
    fn a_long_turn_keeps_its_agent_prompts_and_last_main_reply() {
        let live = ended(3, NOW, TurnOutcome::Completed {});
        let mut items = vec![
            prompt(1, 1, NOW - 10, boss()),
            prompt(2, 2, NOW - 9, boss()),
            reply(2, NOW - 8, "  done  "),
            prompt(
                3,
                3,
                NOW - 7,
                Some(PromptSource::Chasm {
                    reason: ChasmSource::Report { session: me() },
                }),
            ),
        ];
        items.extend((0..600).map(|i| reply(3, NOW - 600 + i, "   ")));
        let mut child = reply(3, NOW - 1, "child");
        child.scope = ScopeId::Agent {
            task: chasm_model::TaskId("other".into()),
        };
        items.push(child);
        let owed = reports(&live, 1, &items);
        assert_eq!(owed.len(), 1);
        let from = BOSS.parse().unwrap();
        assert_eq!(owed[0].prompts, [(action(1), from), (action(2), from)]);
        assert_eq!(
            owed[0].what,
            What::Ended {
                outcome: TurnOutcome::Completed {},
                reply: Some("done".into()),
            }
        );
    }

    /// A turn that waits on the user owes a report of the request.
    #[test]
    fn a_turn_waiting_on_the_user_owes_a_report_of_each_request() {
        let mut live = LiveState {
            turn: TurnState::Running {
                turn: turn(3),
                cause: chasm_model::TurnCause::Steer {
                    action: Some(action(3)),
                },
                since_ms: NOW - 2000,
                work: chasm_model::WorkClock::start(0),
            },
            ..LiveState::default()
        };
        live.open_requests.push(OpenRequest {
            id: RequestId {
                run: RunSeq(1),
                provider: "r1".into(),
            },
            req: Request::Approval {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                item: None,
                always: None,
                options: None,
                subagent: None,
            },
            opened_ms: NOW,
        });
        let mut items = vec![
            prompt(1, 1, NOW - 3000, boss()),
            prompt(2, 2, NOW - 2000, boss()),
        ];
        items.extend((0..600).map(|i| reply(2, NOW - 1900 + i, "working")));
        items.push(prompt(3, 3, NOW - 1000, boss()));
        let owed = reports(&live, 2, &items);
        assert_eq!(owed.len(), 1, "{owed:?}");
        let boss: SessionId = BOSS.parse().unwrap();
        assert_eq!(owed[0].prompts, [(action(2), boss), (action(3), boss)]);
        assert_eq!(
            text(&owed[0].what, "scene", "01M9JANFQK").unwrap(),
            "[Agent scene needs you, sent through chasm.]\n\n\
             It waits on approval to run Bash. Look with: chasm agent read 01M9JANFQK"
        );
    }

    #[test]
    fn a_report_carries_the_reply_cut_short_and_none_for_an_interrupt() {
        let done = |reply: &str| What::Ended {
            outcome: TurnOutcome::Completed {},
            reply: Some(reply.into()),
        };
        assert_eq!(
            text(&done("RESULT: success"), "scene", "01M9").unwrap(),
            "[Agent scene finished its turn, sent through chasm.]\n\nRESULT: success"
        );
        let long = text(&done(&"é".repeat(MAX_REPLY)), "scene", "01M9").unwrap();
        assert!(long.ends_with("(cut short; the rest: chasm agent read 01M9)"));
        assert!(long.len() < MAX_REPLY + 200);
        let interrupted = What::Ended {
            outcome: TurnOutcome::Interrupted {},
            reply: None,
        };
        assert_eq!(text(&interrupted, "scene", "01M9"), None);
    }
}
