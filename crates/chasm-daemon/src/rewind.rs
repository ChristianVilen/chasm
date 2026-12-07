//! `Rewind`: takes a session back to just before one of its prompts.
//!
//! A rewind is a `session_rewinds` row, and its effect on the timeline is a
//! function of the evidence and those rows ([`Cuts`]): the session actor
//! decodes the run the prompt went to up to the prompt's write, ends it as
//! [`RunOutcome::Rewound`], and skips the runs after it up to the one that
//! was current then. Nothing is deleted, so a projection rebuilt from
//! scratch shows the same timeline, and an undo only deletes the row.
//!
//! The agent goes on from before the prompt: the next run continues the
//! agent's session at the entry before the prompt's
//! ([`HarnessDriver::rewind_point`]), or afresh where the prompt was the
//! first, until a run names a session of its own (`continued_by`).
//!
//! The files go back, if asked, to the checkpoint taken before the prompt
//! ([`crate::checkpoints`]), keeping what they were first under an undo ref.
//!
//! [`HarnessDriver::rewind_point`]: crate::harness::HarnessDriver::rewind_point

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chasm_model::{
    ActionId, Attachment, Item, ItemBody, ItemId, ItemStatus, LiveState, RewoundFiles, RunOutcome,
    RunSeq, ScopeId, SessionId, TaskStatus, TurnState,
};
use chasm_protocol::{FetchError, MAX_REWIND_PATHS, Rejection, RewindFiles, RewindPreview};
use chasm_worktree::checkpoint::{self, Checkpoint};
use rusqlite::{Connection, OptionalExtension, params};

use crate::source::parse_run;
use crate::{Shared, now_ms};

/// A rewind as `session_rewinds` records it.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub action: ActionId,
    pub prompt_text: String,
    pub cut_run: RunSeq,
    pub cut_seq: u64,
    pub after_run: RunSeq,
    pub provider: Option<String>,
    pub resume_at: Option<String>,
    pub continued_by: Option<String>,
    pub files: RewoundFiles,
    pub top: Option<String>,
    pub undo_ref: Option<String>,
    /// The agent starts afresh, owed the conversation kept.
    pub catch_up: bool,
    pub created_at: i64,
}

const COLUMNS: &str = "action_id, prompt_text, cut_run, cut_seq, after_run, provider, resume_at, \
                       continued_by, files, top, undo_ref, created_at, catch_up";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let bad = |what: &str| rusqlite::Error::InvalidColumnName(what.to_owned());
    let run = |s: String| parse_run(&s).ok_or_else(|| bad(&s));
    Ok(Row {
        action: r
            .get::<_, String>(0)?
            .parse()
            .map_err(|_| bad("action_id"))?,
        prompt_text: r.get(1)?,
        cut_run: run(r.get(2)?)?,
        cut_seq: r.get::<_, i64>(3)? as u64,
        after_run: run(r.get(4)?)?,
        provider: r.get(5)?,
        resume_at: r.get(6)?,
        continued_by: r.get(7)?,
        files: serde_json::from_str(&r.get::<_, String>(8)?).map_err(|_| bad("files"))?,
        top: r.get(9)?,
        undo_ref: r.get(10)?,
        created_at: r.get(11)?,
        catch_up: r.get(12)?,
    })
}

/// The session's rewinds, oldest first.
pub(crate) fn rows(db: &Connection, session: &str) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {COLUMNS} FROM session_rewinds WHERE session_id = ?1 ORDER BY seq"
    ))?;
    stmt.query_map([session], row)?.collect()
}

fn latest(db: &Connection, session: &str) -> rusqlite::Result<Option<Row>> {
    db.query_row(
        &format!(
            "SELECT {COLUMNS} FROM session_rewinds WHERE session_id = ?1 \
             ORDER BY seq DESC LIMIT 1"
        ),
        [session],
        row,
    )
    .optional()
}

/// Where a run cut by a rewind ends.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cut {
    /// The `obs_seq` of the prompt's write: evidence from it on is dropped.
    pub seq: u64,
    pub outcome: RunOutcome,
    pub at_ms: i64,
}

/// What the session's rewinds keep of its evidence.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Cuts {
    /// The rewinds, oldest first, with what each did to the files: all of
    /// them a projection shows that can change, so what it is keyed by.
    pub key: Vec<(ActionId, RewoundFiles)>,
    cuts: BTreeMap<RunSeq, Cut>,
    /// Runs none of whose evidence is kept: after the first, through the
    /// second.
    skipped: Vec<(RunSeq, RunSeq)>,
}

impl Cuts {
    pub fn load(db: &Connection, session: &str) -> Result<Self, String> {
        rows(db, session)
            .map(|rows| Self::of(&rows))
            .map_err(|e| format!("cannot read its rewinds: {e}"))
    }

    /// A later rewind's cut can only be at or before what the earlier ones
    /// kept, so the earliest cut of a run is the one that holds.
    fn of(rows: &[Row]) -> Self {
        let mut cuts = Self::default();
        for r in rows {
            cuts.key.push((r.action, r.files.clone()));
            let cut = Cut {
                seq: r.cut_seq,
                outcome: RunOutcome::Rewound {
                    rewind: r.action,
                    prompt: chasm_model::prompt_title(&r.prompt_text).unwrap_or_default(),
                    files: r.files.clone(),
                    context: r.catch_up,
                },
                at_ms: r.created_at,
            };
            match cuts.cuts.get(&r.cut_run) {
                Some(kept) if kept.seq <= cut.seq => {}
                _ => {
                    cuts.cuts.insert(r.cut_run, cut);
                }
            }
            if r.after_run > r.cut_run {
                cuts.skipped.push((r.cut_run, r.after_run));
            }
        }
        cuts
    }

    /// Whether none of `run`'s evidence is kept.
    pub fn skipped(&self, run: RunSeq) -> bool {
        self.skipped
            .iter()
            .any(|(after, through)| *after < run && run <= *through)
    }

    /// Where `run`'s kept evidence ends, if a rewind cut it.
    pub fn cut(&self, run: RunSeq) -> Option<&Cut> {
        self.cuts.get(&run)
    }
}

/// Records that `run` named the agent's session `provider`: a rewind
/// whose runs came before it is continued.
pub(crate) fn named(
    db: &Connection,
    session: &str,
    run: RunSeq,
    provider: &str,
) -> rusqlite::Result<()> {
    let Some(latest) = latest(db, session)? else {
        return Ok(());
    };
    // The session rewound from is still the one known until the run
    // names its own.
    if latest.continued_by.is_some()
        || run <= latest.after_run
        || latest.provider.as_deref() == Some(provider)
    {
        return Ok(());
    }
    db.execute(
        "UPDATE session_rewinds SET continued_by = ?1 WHERE action_id = ?2",
        params![run.to_string(), latest.action.to_string()],
    )
    .map(drop)
}

/// How the next run continues the agent after a rewind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Continue {
    /// Forks the agent's session `provider` at `at`.
    Fork { provider: String, at: String },
    /// Opens a new session.
    Afresh,
}

/// The longest catch-up a prompt carries, in bytes; older turns are left
/// out of a longer one.
const CATCH_UP_BYTES: usize = 200_000;

/// The rewind whose conversation kept the agent is owed, if one is: the
/// latest, if it started the agent afresh and no prompt carried it yet.
/// A prompt carries it once its write reached the agent, or while that
/// write is on its way; one whose write failed, or may not have reached
/// the agent, leaves it owed, as a second copy is better than none.
pub(crate) fn owed(db: &Connection, session: &str) -> rusqlite::Result<Option<ActionId>> {
    let Some(latest) = latest(db, session)? else {
        return Ok(None);
    };
    if !latest.catch_up {
        return Ok(None);
    }
    let carried: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM prompts p JOIN outbox o ON o.intent_id = p.intent_id \
         WHERE p.session_id = ?1 AND p.catch_up = ?2 AND o.status IN ('pending', 'written'))",
        params![session, latest.action.to_string()],
        |r| r.get(0),
    )?;
    Ok((!carried).then_some(latest.action))
}

/// The prompts and replies of the main conversation in `items`, in order.
fn conversation(items: &[Item]) -> Vec<(&'static str, &str)> {
    items
        .iter()
        .filter(|i| i.scope == (ScopeId::Main {}) && i.status == ItemStatus::Complete)
        .filter_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(("User", text.as_str())),
            ItemBody::AssistantText { text, .. } => Some(("Assistant", text.as_str())),
            _ => None,
        })
        .filter(|(_, text)| !text.trim().is_empty())
        .collect()
}

/// The text that gives an agent started afresh by a rewind the
/// conversation kept: the session's timeline, newest turns first to stay
/// within `budget` bytes.
pub(crate) fn catch_up(items: &[Item], budget: usize) -> String {
    let budget = budget.min(CATCH_UP_BYTES);
    let turns = conversation(items);
    let mut kept = Vec::new();
    let mut used = 0;
    for (who, text) in turns.iter().rev() {
        let part = format!("{who}: {}\n\n", text.trim());
        if used + part.len() > budget {
            break;
        }
        used += part.len();
        kept.push(part);
    }
    let left_out = turns.len() - kept.len();
    kept.reverse();
    let mut out = String::from(
        "<earlier-conversation>\nThis session was rewound, and you are starting it \
         afresh. Here is the conversation so far, as context; carry on from it with the \
         message after this block.\n\n",
    );
    if left_out > 0 {
        out.push_str(&format!("({left_out} earlier messages left out)\n\n"));
    }
    out.extend(kept);
    out.push_str("</earlier-conversation>");
    out
}

/// How the session's next run continues its agent, if a rewind decides it.
pub(crate) fn pending(db: &Connection, session: &str) -> Result<Option<Continue>, String> {
    let latest = latest(db, session).map_err(|e| e.to_string())?;
    Ok(latest
        .filter(|r| r.continued_by.is_none())
        .map(|r| match (r.provider, r.resume_at) {
            (Some(provider), Some(at)) => Continue::Fork { provider, at },
            _ => Continue::Afresh,
        }))
}

/// The prompt a rewind goes back to, found before its transaction.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub prompt: ActionId,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub cut_run: RunSeq,
    pub cut_seq: u64,
    pub provider: Option<String>,
    pub resume_at: Option<String>,
    /// The prompts that leave the timeline, the target first.
    pub prompts: u32,
    /// Those of them chasm sent.
    pub discarded: Vec<ActionId>,
    /// The agent starts afresh, owed the conversation before the prompt.
    pub catch_up: bool,
    pub live: LiveState,
}

/// A prompt as `prompts` records it.
struct Sent {
    text: String,
    attachments: String,
    mode: String,
    status: String,
    run: Option<String>,
    intent: Option<String>,
}

/// The prompt `to` of `session` and how its agent continues from before
/// it.
pub(crate) fn target(
    shared: &Shared,
    session: SessionId,
    to: &ItemId,
) -> Result<Target, Rejection> {
    let id = session.to_string();
    let cannot = |reason: &str| Rejection::CannotRewind {
        reason: reason.to_owned(),
    };
    let internal = |message: String| Rejection::Internal { message };
    let known: bool = shared
        .db()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE session_id = ?1)",
            [&id],
            |r| r.get(0),
        )
        .map_err(|e| internal(e.to_string()))?;
    if !known {
        return Err(Rejection::NotFound {});
    }
    let driver = crate::harness::session_launcher(&shared.db(), &id).map_err(internal)?;
    let live = shared.engine().live(&id).map_err(internal)?;
    let items = crate::fork::timeline(shared, &id)?;
    let at = items
        .iter()
        .position(|item| item.id == *to)
        .ok_or(Rejection::NotFound {})?;
    let ItemBody::UserMessage {
        action: Some(prompt),
        ..
    } = &items[at].body
    else {
        return Err(cannot("only a prompt this session sent can be rewound to"));
    };
    let prompts = items[at..]
        .iter()
        .filter(|item| matches!(item.body, ItemBody::UserMessage { .. }))
        .count() as u32;
    let discarded = (items[at..].iter())
        .filter_map(|item| match &item.body {
            ItemBody::UserMessage {
                action: Some(a), ..
            } => Some(*a),
            _ => None,
        })
        .collect();
    let sent = shared
        .db()
        .query_row(
            "SELECT text, attachments, mode, status, run, intent_id FROM prompts \
             WHERE action_id = ?1 AND session_id = ?2",
            params![prompt.to_string(), id],
            |r| {
                Ok(Sent {
                    text: r.get(0)?,
                    attachments: r.get(1)?,
                    mode: r.get(2)?,
                    status: r.get(3)?,
                    run: r.get(4)?,
                    intent: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?;
    let Some(Sent {
        text,
        attachments,
        mode,
        status,
        run: Some(run),
        intent: Some(intent),
    }) = sent
    else {
        return Err(cannot("chasm has no record of sending that prompt"));
    };
    if mode != "queue" || status != "dispatched" {
        return Err(cannot("that prompt didn't start a turn"));
    }
    let cut_run = parse_run(&run).ok_or_else(|| internal(format!("bad run {run}")))?;
    let cut_seq = accepted(shared, &id, cut_run, crate::outbox::req_id(&intent))
        .map_err(internal)?
        .ok_or_else(|| cannot("the run has no record of the prompt's write"))?;
    let provider = live
        .provider_session
        .clone()
        .ok_or_else(|| cannot("the agent never named its session"))?;
    let resume_at = driver
        .rewind_point(shared, &id, &provider, &prompt.user_uuid())
        .map_err(|reason| Rejection::CannotRewind { reason })?;
    let catch_up = driver.rewinds_afresh() && !conversation(&items[..at]).is_empty();
    Ok(Target {
        prompt: *prompt,
        text,
        attachments: crate::attach::from_json(&attachments),
        cut_run,
        cut_seq,
        provider: Some(provider),
        resume_at,
        prompts,
        discarded,
        catch_up,
        live,
    })
}

/// Whether the prompt written to `cut_run` at `cut_seq` is still in
/// `session`'s conversation: no rewind took it out, from its cut on
/// through the run it ended.
pub(crate) fn kept(
    db: &Connection,
    session: &str,
    cut_run: RunSeq,
    cut_seq: u64,
) -> rusqlite::Result<bool> {
    Ok(rows(db, session)?
        .iter()
        .all(|r| (cut_run, cut_seq) < (r.cut_run, r.cut_seq) || cut_run > r.after_run))
}

/// The `obs_seq` of the `Accepted` record of write `req_id` to `run`.
fn accepted(
    shared: &Shared,
    session: &str,
    run: RunSeq,
    req_id: u128,
) -> Result<Option<u64>, String> {
    use chasm_run::session_dir::InRecord;
    let mut found = None;
    let mut log = Default::default();
    shared
        .engine()
        .source()
        .visit_in(session, run, &mut log, 0, &mut |record| {
            if let InRecord::Accepted {
                req_id: r, obs_seq, ..
            } = record
                && r == req_id
                && found.is_none()
            {
                found = Some(obs_seq);
            }
        })
        .map_err(|e| format!("cannot read in.log of run {run}: {e}"))?;
    Ok(found)
}

/// The checkpoint a rewind to `prompt` restores, and the worktree it is in.
#[derive(Clone, Debug)]
pub(crate) struct Files {
    pub top: PathBuf,
    pub checkpoint: Checkpoint,
}

/// Another session working in the same worktree.
struct Sharing {
    title: String,
    running: bool,
}

/// The checkpoint before `prompt`, or why its files can't be restored.
fn files(shared: &Shared, session: &str, prompt: ActionId) -> Result<Files, String> {
    let recorded = crate::checkpoints::recorded(&shared.db(), session, &prompt.to_string())
        .map_err(|e| e.to_string())?;
    let top = match recorded {
        Some(crate::checkpoints::Recorded::Ready { top }) => top,
        Some(crate::checkpoints::Recorded::Missing { status, detail }) => {
            return Err(match status.as_str() {
                "not_git" => "the session's directory isn't in a git repository".to_owned(),
                "slow" => "taking the checkpoint before that prompt took too long".to_owned(),
                _ => format!("there is no checkpoint before that prompt: {detail}"),
            });
        }
        None => return Err("there is no checkpoint before that prompt".to_owned()),
    };
    let tools = crate::worktree::tools()?;
    let reference = crate::checkpoints::reference(session, &prompt.to_string());
    let checkpoint = checkpoint::load(&tools, &top, &reference)?
        .ok_or("the checkpoint before that prompt was deleted")?;
    Ok(Files { top, checkpoint })
}

/// The other sessions, not settled, whose directory is in `top`.
fn sharing(shared: &Shared, session: &str, top: &Path) -> Result<Vec<Sharing>, String> {
    let others: Vec<(String, String)> = {
        let db = shared.db();
        let mut stmt = db
            .prepare(
                "SELECT s.session_id, s.cwd FROM sessions s WHERE s.session_id != ?1 \
                 AND NOT EXISTS (SELECT 1 FROM dispositions d \
                   WHERE d.session_id = s.session_id AND d.kind = 'settled')",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|e| e.to_string())?
    };
    let mut out = Vec::new();
    for (id, cwd) in others {
        let inside = Path::new(&cwd)
            .canonicalize()
            .is_ok_and(|cwd| cwd.starts_with(top));
        if !inside {
            continue;
        }
        let live = shared.engine().live(&id)?;
        out.push(Sharing {
            title: live
                .title
                .clone()
                .or_else(|| live.first_prompt.clone())
                .unwrap_or(id),
            running: matches!(live.turn, TurnState::Running { .. }),
        });
    }
    Ok(out)
}

/// What a `Rewind` needs before its transaction.
pub(crate) struct Prepared {
    pub target: Target,
    pub files: Option<Files>,
}

pub(crate) fn prepare(
    shared: &Shared,
    session: SessionId,
    to: &ItemId,
    with_files: bool,
) -> Result<Prepared, Rejection> {
    let target = target(shared, session, to)?;
    let files = if with_files {
        let id = session.to_string();
        let cannot = |reason: String| Rejection::CannotRewind {
            reason: format!("the files can't be restored: {reason}"),
        };
        let files = files(shared, &id, target.prompt).map_err(cannot)?;
        let busy = sharing(shared, &id, &files.top)
            .map_err(cannot)?
            .into_iter()
            .find(|s| s.running);
        if let Some(busy) = busy {
            return Err(cannot(format!("“{}” is running a turn there", busy.title)));
        }
        Some(files)
    } else {
        None
    };
    Ok(Prepared { target, files })
}

/// Records rewind `action` of `session` to `prepared`'s prompt, the run
/// `after_run` current, in `tx`, and puts the prompt into the draft.
pub(crate) fn record(
    tx: &Connection,
    action: ActionId,
    session: &str,
    prepared: &Prepared,
    after_run: RunSeq,
    now: i64,
) -> rusqlite::Result<()> {
    let t = &prepared.target;
    // Until they are, a rewind that asked for them says they weren't.
    let files = match &prepared.files {
        Some(_) => RewoundFiles::Failed {
            message: "chasmd stopped before restoring them".to_owned(),
        },
        None => RewoundFiles::Kept {},
    };
    tx.execute(
        "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
         cut_run, cut_seq, after_run, provider, resume_at, files, top, created_at, \
         catch_up, discarded) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            action.to_string(),
            session,
            t.prompt.to_string(),
            t.text,
            t.cut_run.to_string(),
            t.cut_seq as i64,
            after_run.to_string(),
            t.provider,
            t.resume_at,
            serde_json::to_string(&files).expect("files encode"),
            prepared
                .files
                .as_ref()
                .map(|f| f.top.to_string_lossy().into_owned()),
            now,
            t.catch_up,
            serde_json::to_string(&t.discarded).expect("ids encode"),
        ],
    )?;
    crate::command::draft_prepend(tx, session, &t.text, &t.attachments)
}

/// After rewind `action` committed: restores the files, if asked, and has
/// the session projected again.
pub(crate) fn applied(shared: &Shared, session: &str, action: ActionId, files: Option<Files>) {
    if let Some(files) = files {
        let outcome = restore_files(session, action, &files);
        let (outcome, undo) = match outcome {
            Ok((paths, undo)) => (RewoundFiles::Restored { paths }, Some(undo)),
            Err(message) => {
                eprintln!("chasmd: session {session}: rewind {action}: {message}");
                (RewoundFiles::Failed { message }, None)
            }
        };
        let done = shared.db().execute(
            "UPDATE session_rewinds SET files = ?1, undo_ref = ?2 WHERE action_id = ?3",
            params![
                serde_json::to_string(&outcome).expect("files encode"),
                undo,
                action.to_string()
            ],
        );
        if let Err(e) = done {
            eprintln!("chasmd: session {session}: cannot record rewind {action}'s files: {e}");
        }
    }
    shared.engine().rewound(session);
}

/// The ref keeping the files a rewind or its undo found.
fn undo_ref(session: &str, action: ActionId) -> String {
    format!("{}undo-{action}", crate::checkpoints::prefix(session))
}

/// Restores `files`, returning how many paths changed and the undo ref.
fn restore_files(session: &str, action: ActionId, files: &Files) -> Result<(u32, String), String> {
    let tools = crate::worktree::tools()?;
    let preview =
        checkpoint::preview(&tools, &files.top, &files.checkpoint).map_err(|e| e.to_string())?;
    let undo = undo_ref(session, action);
    checkpoint::restore(&tools, &files.top, &files.checkpoint, &undo, now_ms())
        .map_err(|e| e.to_string())?;
    Ok((preview.paths.len() as u32, undo))
}

/// What undoing a rewind leaves to do after its transaction: the files
/// to put back.
pub(crate) struct Undone {
    /// The worktree's top, the ref keeping what the rewind found, and the
    /// checkpoint it restored.
    files: Option<(PathBuf, String, String)>,
}

/// Deletes rewind `rewind` of `session` in `tx`, if it is the latest and
/// no prompt was sent since.
pub(crate) fn undo(
    tx: &Connection,
    session: &str,
    rewind: ActionId,
    current: Option<&str>,
) -> rusqlite::Result<Result<Undone, Rejection>> {
    let Some(latest) = latest(tx, session)? else {
        return Ok(Err(Rejection::NotFound {}));
    };
    if latest.action != rewind {
        let known: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM session_rewinds WHERE action_id = ?1 \
             AND session_id = ?2)",
            params![rewind.to_string(), session],
            |r| r.get(0),
        )?;
        return Ok(Err(if known {
            Rejection::AlreadyResolved {}
        } else {
            Rejection::NotFound {}
        }));
    }
    let queued: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 AND status = 'queued')",
        [session],
        |r| r.get(0),
    )?;
    if queued || current != Some(latest.after_run.to_string().as_str()) {
        return Ok(Err(Rejection::AlreadyResolved {}));
    }
    // The prompt leaves the draft again, unless it was edited there.
    let attachments: Option<String> = tx
        .query_row(
            "SELECT p.attachments FROM session_rewinds r \
             JOIN prompts p ON p.action_id = r.prompt_action WHERE r.action_id = ?1",
            [rewind.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let prompt: String = tx.query_row(
        "SELECT prompt_action FROM session_rewinds WHERE action_id = ?1",
        [rewind.to_string()],
        |r| r.get(0),
    )?;
    tx.execute(
        "DELETE FROM session_rewinds WHERE action_id = ?1",
        [rewind.to_string()],
    )?;
    let attachments = crate::attach::from_json(&attachments.unwrap_or_default());
    crate::command::draft_unprepend(tx, session, &latest.prompt_text, &attachments)?;
    let files = match (&latest.files, &latest.top, &latest.undo_ref) {
        (RewoundFiles::Restored { .. }, Some(top), Some(undo)) => Some((
            PathBuf::from(top),
            undo.clone(),
            crate::checkpoints::reference(session, &prompt),
        )),
        _ => None,
    };
    Ok(Ok(Undone { files }))
}

/// After undo `action` of a rewind committed: puts the files back, and
/// has the session projected again. Once they are back, no row names the
/// rewind's undo ref, and it goes. So does the one this keeps of the
/// files it found, unless they changed since the rewind: then it stays,
/// and the log names it.
pub(crate) fn undone(shared: &Shared, session: &str, action: ActionId, undone: Undone) {
    if let Some((top, kept, restored)) = undone.files {
        let put_back = crate::worktree::tools().and_then(|tools| {
            let found = checkpoint::load(&tools, &top, &kept)?
                .ok_or("the files the rewind found were deleted")?;
            let meanwhile = undo_ref(session, action);
            let replaced = checkpoint::restore(&tools, &top, &found, &meanwhile, now_ms())
                .map_err(|e| e.to_string())?;
            let left = checkpoint::load(&tools, &top, &restored)?;
            let unchanged = left.is_some_and(|l| {
                (&l.index_tree, &l.work_tree) == (&replaced.index_tree, &replaced.work_tree)
            });
            if unchanged {
                checkpoint::delete(&tools, &top, &[kept, meanwhile])
            } else {
                eprintln!(
                    "chasmd: session {session}: the files changed after the rewind; \
                     what the undo replaced is kept in {meanwhile}"
                );
                checkpoint::delete(&tools, &top, &[kept])
            }
        });
        if let Err(e) = put_back {
            eprintln!("chasmd: session {session}: cannot put the files back: {e}");
        }
    }
    shared.engine().rewound(session);
}

/// Answers `RewindPreview`. Reads git, so on a thread of the caller's.
pub(crate) fn preview(
    shared: &Shared,
    session: SessionId,
    to: &ItemId,
) -> Result<RewindPreview, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let target = match target(shared, session, to) {
        Ok(target) => target,
        Err(Rejection::NotFound {}) => return Err(FetchError::NotFound {}),
        Err(Rejection::Internal { message }) => return Err(internal(message)),
        Err(other) => {
            return Ok(RewindPreview {
                prompts: 0,
                refused: Some(match other {
                    Rejection::CannotRewind { reason } => reason,
                    other => format!("{other:?}"),
                }),
                files: RewindFiles::Unavailable {
                    reason: String::new(),
                },
                tasks: Vec::new(),
            });
        }
    };
    let id = session.to_string();
    let files = match files(shared, &id, target.prompt) {
        Err(reason) => RewindFiles::Unavailable { reason },
        Ok(files) => {
            let tools = crate::worktree::tools().map_err(internal)?;
            match checkpoint::preview(&tools, &files.top, &files.checkpoint) {
                Err(e) => RewindFiles::Unavailable {
                    reason: e.to_string(),
                },
                Ok(preview) => {
                    let sharing = sharing(shared, &id, &files.top).map_err(internal)?;
                    match sharing.iter().find(|s| s.running) {
                        Some(busy) => RewindFiles::Unavailable {
                            reason: format!("“{}” is running a turn there", busy.title),
                        },
                        None => RewindFiles::Available {
                            changed: preview.paths.len() as u32,
                            paths: preview.paths.into_iter().take(MAX_REWIND_PATHS).collect(),
                            commits_since: preview.commits_since,
                            sharing: sharing.into_iter().map(|s| s.title).collect(),
                        },
                    }
                }
            }
        }
    };
    Ok(RewindPreview {
        prompts: target.prompts,
        refused: None,
        files,
        tasks: target
            .live
            .tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Running)
            .map(|t| t.description.clone())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewind(n: u8, cut_run: u32, cut_seq: u64, after_run: u32) -> Row {
        Row {
            action: format!("01JEB6Q9X1Y2Z3A4B5C6D7E8H{n}").parse().unwrap(),
            prompt_text: format!("prompt {n}"),
            cut_run: RunSeq(cut_run),
            cut_seq,
            after_run: RunSeq(after_run),
            provider: None,
            resume_at: None,
            continued_by: None,
            files: RewoundFiles::Kept {},
            top: None,
            undo_ref: None,
            catch_up: false,
            created_at: 0,
        }
    }

    fn said(n: u32, user: bool, text: &str) -> Item {
        Item {
            id: ItemId::user(&format!("u{n}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 0,
            body: match user {
                true => ItemBody::UserMessage {
                    text: text.to_owned(),
                    action: None,
                    attachments: Vec::new(),
                    from: None,
                },
                false => ItemBody::AssistantText {
                    text: text.to_owned(),
                    resume_at: None,
                },
            },
        }
    }

    /// A catch-up holds the conversation, the newest messages first to
    /// stay within its budget, and says how many it left out.
    #[test]
    fn a_catch_up_keeps_the_newest_messages_within_its_budget() {
        let items = [
            said(1, true, "first question"),
            said(2, false, "first answer"),
            said(3, true, "second question"),
            said(4, false, "second answer"),
        ];
        let all = catch_up(&items, usize::MAX);
        assert!(all.contains("User: first question\n\nAssistant: first answer"));
        assert!(!all.contains("left out"));
        let budget = "User: second question\n\nAssistant: second answer\n\n".len();
        let some = catch_up(&items, budget);
        assert!(some.contains("(2 earlier messages left out)"), "{some}");
        assert!(!some.contains("first"), "{some}");
        assert!(some.contains("Assistant: second answer"), "{some}");
    }

    /// The conversation a rewind owes the agent stays owed until the
    /// prompt carrying it is written, or on its way.
    #[test]
    fn a_catch_up_is_owed_until_its_prompt_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let rewind = "01JEB6Q9X1Y2Z3A4B5C6D7E8H1";
        db.execute(
            "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
             cut_run, cut_seq, after_run, files, created_at, catch_up) \
             VALUES (?1, 's', 'p', 'text', '1', 0, '1', '{\"Kept\":{}}', 0, 1)",
            [rewind],
        )
        .unwrap();
        let owed = |db: &Connection| owed(db, "s").unwrap().map(|a| a.to_string());
        assert_eq!(owed(&db).as_deref(), Some(rewind));
        let carrier = "01JEB6Q9X1Y2Z3A4B5C6D7E8H2";
        crate::outbox::enqueue_action(
            &db,
            "i",
            "s",
            "2",
            "user",
            b"{}",
            Some(carrier.parse().unwrap()),
            0,
        )
        .unwrap();
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, run, intent_id, \
             queued_at, catch_up) VALUES (?1, 's', 'typed', 'queue', 'dispatched', '2', 'i', 0, ?2)",
            [carrier, rewind],
        )
        .unwrap();
        for (status, still_owed) in [
            ("pending", false),
            ("failed", true),
            ("unsent", true),
            ("uncertain", true),
            ("written", false),
        ] {
            db.execute("UPDATE outbox SET status = ?1", [status])
                .unwrap();
            assert_eq!(owed(&db).is_some(), still_owed, "{status}");
        }
    }

    #[test]
    fn a_rewind_cuts_its_run_and_skips_the_runs_after_it() {
        let cuts = Cuts::of(&[rewind(1, 2, 40, 4)]);
        assert_eq!(cuts.cut(RunSeq(2)).unwrap().seq, 40);
        assert!(cuts.cut(RunSeq(1)).is_none());
        assert!(!cuts.skipped(RunSeq(2)));
        assert!(cuts.skipped(RunSeq(3)));
        assert!(cuts.skipped(RunSeq(4)));
        assert!(!cuts.skipped(RunSeq(5)));
    }

    #[test]
    fn an_earlier_cut_of_a_run_holds_over_a_later_one() {
        let cuts = Cuts::of(&[rewind(1, 2, 40, 2), rewind(2, 2, 10, 3)]);
        let cut = cuts.cut(RunSeq(2)).unwrap();
        assert_eq!(cut.seq, 10);
        assert!(matches!(
            &cut.outcome,
            RunOutcome::Rewound { prompt, .. } if prompt == "prompt 2"
        ));
        assert!(cuts.skipped(RunSeq(3)));
    }
}
