//! `Rewind`: takes a session back to just before one of its prompts.
//!
//! A rewind is a `session_rewinds` row, and its effect on the timeline is a
//! function of the evidence and those rows ([`Cuts`]): the session actor
//! decodes the run the prompt went to up to the prompt's write, ends it as
//! [`RunOutcome::Rewound`], and skips the runs after it up to the one that
//! was current then. Nothing is deleted, so a projection rebuilt from
//! scratch shows the same timeline, and an undo only deletes the row. The
//! actor needn't decode it all again: it goes back to the
//! [`crate::cache::Mark`] kept before the prompt, and shows the run ended
//! there while its agent still exits. A prompt sent meanwhile waits for
//! that ([`stops`]).
//!
//! The agent goes on from before the prompt: the next run continues the
//! agent's session at the entry before the prompt's
//! ([`HarnessDriver::rewind_point`]), or afresh where the prompt was the
//! first, until a run names a session of its own (`continued_by`). Where
//! the agent can't go back there, as Claude can't past a compaction, it
//! starts afresh too, and is owed the conversation kept
//! ([`crate::carry`]). That is found when the session is rewound or, for a
//! compaction since, when its next run starts ([`afresh`]): a rewind never
//! leaves a session that can't go on.
//!
//! The files go back, if asked, to the checkpoint taken before the prompt
//! ([`crate::checkpoints`]), keeping what they were first under an undo ref.
//! That step is a `rewind_files` row, written with the stop of the run and
//! before git touches anything; the rewind's own row is written, with how
//! the files went, in the transaction that deletes it ([`finish`]). So the
//! conversation and the files change together, and a row chasmd finds when
//! it starts is finished then ([`recover`]). An undo puts the files back
//! under such a row before its transaction ([`put_back`]), so it answers
//! `Done` only once they are back, and one cut short is rolled back.
//!
//! [`HarnessDriver::rewind_point`]: crate::harness::HarnessDriver::rewind_point

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chasm_model::{
    ActionId, Attachment, ItemBody, ItemId, LiveState, RewoundFiles, RunOutcome, RunSeq, SessionId,
    TaskStatus, TurnState,
};
use chasm_protocol::{FetchError, MAX_REWIND_PATHS, Rejection, RewindFiles, RewindPreview};
use chasm_worktree::GitError;
use chasm_worktree::checkpoint::{self, Checkpoint, Unavailable};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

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
    /// The agent is owed the conversation kept: it starts afresh, or goes
    /// back to before the turn its prompt joined.
    pub catch_up: bool,
    /// The prompt the catch-up starts at, the one that started the turn
    /// the rewind's prompt joined; `None` carries all of it.
    pub carry_from: Option<ActionId>,
    pub created_at: i64,
}

const COLUMNS: &str = "action_id, prompt_text, cut_run, cut_seq, after_run, provider, resume_at, \
                       continued_by, files, top, undo_ref, created_at, catch_up, carry_from";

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
        carry_from: (r.get::<_, Option<String>>(13)?)
            .map(|a| a.parse().map_err(|_| bad("carry_from")))
            .transpose()?,
    })
}

/// The session's rewinds, oldest first.
pub(crate) fn rows(db: &Connection, session: &str) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {COLUMNS} FROM session_rewinds WHERE session_id = ?1 ORDER BY seq"
    ))?;
    stmt.query_map([session], row)?.collect()
}

pub(crate) fn latest(db: &Connection, session: &str) -> rusqlite::Result<Option<Row>> {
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

/// Whether a stop of `run` is the one `session`'s latest rewind made: what
/// comes next goes to a new run, from before the prompt rewound to.
pub(crate) fn stops(db: &Connection, session: &str, run: RunSeq) -> rusqlite::Result<bool> {
    Ok(latest(db, session)?.is_some_and(|r| r.after_run == run))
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
    /// Where each of them cut the evidence.
    at: Vec<(RunSeq, u64)>,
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
            cuts.at.push((r.cut_run, r.cut_seq));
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

    /// Up to where the evidence kept is what a projection with the rewinds
    /// `key` was decoded from: the earliest cut of a rewind only one of
    /// them has. `None` if they are the same, or it isn't known; `was` are
    /// the cuts of `key`, if they are.
    pub fn same_up_to(
        &self,
        key: &[(ActionId, RewoundFiles)],
        was: Option<&Self>,
    ) -> Option<(RunSeq, u64)> {
        let place = |action: ActionId| {
            [Some(self), was]
                .into_iter()
                .flatten()
                .find_map(|c| Some(c.at[c.key.iter().position(|(a, _)| *a == action)?]))
        };
        let gone = key.iter().filter(|r| !self.key.contains(r));
        let new = self.key.iter().filter(|r| !key.contains(r));
        gone.chain(new)
            .map(|(action, _)| place(*action))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min()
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

/// A pending rewind that is to start the agent afresh, as it can't be
/// forked where the rewind recorded.
pub(crate) struct Refresh {
    action: ActionId,
    /// There is a conversation to carry.
    catch_up: bool,
}

/// The change that starts the agent afresh after `session`'s latest rewind.
pub(crate) fn afresh(shared: &Shared, session: &str) -> Result<Option<Refresh>, String> {
    let Some(latest) = latest(&shared.db(), session).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let items = crate::fork::timeline(shared, session).map_err(|e| format!("{e:?}"))?;
    Ok(Some(Refresh {
        action: latest.action,
        catch_up: crate::carry::has_conversation(&items),
    }))
}

impl Refresh {
    /// Records it in `tx`; `Err` if the rewind was undone meanwhile.
    pub(crate) fn record(&self, tx: &Connection) -> rusqlite::Result<Result<(), String>> {
        let changed = tx.execute(
            "UPDATE session_rewinds SET resume_at = NULL, carry_from = NULL, catch_up = ?1 \
             WHERE action_id = ?2",
            params![self.catch_up, self.action.to_string()],
        )?;
        Ok(match changed {
            0 => Err(format!("rewind {} was undone", self.action)),
            _ => Ok(()),
        })
    }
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
    /// The agent is owed the conversation before the prompt, from
    /// `carry_from` on if set.
    pub catch_up: bool,
    pub carry_from: Option<ActionId>,
    pub live: LiveState,
}

/// Why a prompt steered into a running turn can't be rewound to by an
/// agent that forks at turn boundaries, when chasm didn't send the prompt
/// that started that turn.
const STEERED: &str = "that prompt was sent while a turn was running, and joined it; \
     rewind to the prompt that started that turn instead";

/// A prompt as `prompts` records it.
struct Sent {
    text: String,
    attachments: String,
    /// Set when the prompt went out to an idle agent and started a turn,
    /// whatever mode it was sent in.
    started_turn: bool,
    status: String,
    run: Option<String>,
    intent: Option<String>,
}

/// What `session`'s `prompts` row of `prompt` records.
fn sent(shared: &Shared, session: &str, prompt: ActionId) -> Result<Option<Sent>, Rejection> {
    shared
        .db()
        .query_row(
            "SELECT text, attachments, wait_turn IS NOT NULL, status, run, intent_id FROM prompts \
             WHERE action_id = ?1 AND session_id = ?2",
            params![prompt.to_string(), session],
            |r| {
                Ok(Sent {
                    text: r.get(0)?,
                    attachments: r.get(1)?,
                    started_turn: r.get(2)?,
                    status: r.get(3)?,
                    run: r.get(4)?,
                    intent: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })
}

/// The `obs_seq` and bytes of the write of intent `intent` to `run` that
/// the shim accepted.
fn written(
    shared: &Shared,
    session: &str,
    run: RunSeq,
    intent: &str,
) -> Result<(u64, Vec<u8>), Rejection> {
    let internal = |message: String| Rejection::Internal { message };
    // The outbox retains the request ID even after clearing its payload.
    // A pruned intent can still have a prompt with attachments.
    let req_id = crate::outbox::get(&shared.db(), intent)
        .map_err(|e| internal(e.to_string()))?
        .map_or_else(|| crate::outbox::req_id(intent), |row| row.req_id);
    accepted(shared, session, run, req_id)
        .map_err(internal)?
        .ok_or_else(|| Rejection::CannotRewind {
            reason: "the run has no record of the prompt's write".to_owned(),
        })
}

/// A prompt that started a turn a later one joined.
struct Starter {
    /// Its place in the timeline.
    at: usize,
    action: ActionId,
    run: RunSeq,
    seq: u64,
    payload: Vec<u8>,
}

/// The prompt that started the turn the prompt after `before` joined: the
/// latest of them chasm sent to an idle agent, or that started a turn all
/// the same, passing over others that joined it too.
fn starter(
    shared: &Shared,
    driver: &dyn crate::harness::HarnessDriver,
    session: &str,
    provider: &str,
    before: &[chasm_model::Item],
) -> Result<Starter, Rejection> {
    let cannot = || Rejection::CannotRewind {
        reason: STEERED.to_owned(),
    };
    for (at, item) in before.iter().enumerate().rev() {
        let ItemBody::UserMessage { action, .. } = &item.body else {
            continue;
        };
        let action = action.ok_or_else(cannot)?;
        let Some(Sent {
            started_turn,
            status,
            run,
            intent,
            ..
        }) = sent(shared, session, action)?
        else {
            return Err(cannot());
        };
        let (Some(run), Some(intent), "dispatched") = (run, intent, status.as_str()) else {
            match started_turn {
                true => return Err(cannot()),
                false => continue,
            }
        };
        let run = parse_run(&run).ok_or_else(|| Rejection::Internal {
            message: format!("bad run {run}"),
        })?;
        let (seq, payload) = match written(shared, session, run, &intent) {
            Ok(found) => found,
            Err(_) if !started_turn => continue,
            Err(e) => return Err(e),
        };
        if !started_turn {
            let prompt = crate::harness::Prompt {
                action,
                run,
                seq,
                payload: &payload,
            };
            let own = driver
                .own_turn(shared, session, provider, &prompt)
                .map_err(|reason| Rejection::CannotRewind { reason })?;
            if own.is_none() {
                continue;
            }
        }
        return Ok(Starter {
            at,
            action,
            run,
            seq,
            payload,
        });
    }
    Err(cannot())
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
    let side_chat: Option<bool> = shared
        .db()
        .query_row(
            "SELECT side_chat_of IS NOT NULL FROM sessions WHERE session_id = ?1",
            [&id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?;
    match side_chat {
        None => return Err(Rejection::NotFound {}),
        // It takes no checkpoints, and shares its parent's worktree.
        Some(true) => return Err(Rejection::Unsupported {}),
        Some(false) => {}
    }
    let (driver, _) =
        crate::harness::session_launcher(&shared.db(), &shared.settings.config(), &id)
            .map_err(internal)?;
    let live = shared.engine().live(&id).map_err(internal)?;
    let items = crate::fork::timeline(shared, &id)?;
    let at = items
        .iter()
        .position(|item| item.id == *to)
        .ok_or(Rejection::NotFound {})?;
    let ItemBody::UserMessage {
        action: Some(prompt),
        source,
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
    let Some(Sent {
        text,
        attachments,
        started_turn,
        status,
        run: Some(run),
        intent: Some(intent),
    }) = sent(shared, &id, *prompt)?
    else {
        return Err(cannot("chasm has no record of sending that prompt"));
    };
    let (text, attachments) = crate::attach::editable(text, crate::attach::from_json(&attachments));
    // Pruning blanks only prompts without attachments; one of attachments
    // alone was sent so, as was chasm's prompt about watch findings.
    let findings = matches!(
        source,
        Some(chasm_model::PromptSource::Chasm {
            reason: chasm_model::ChasmSource::Watch {}
        })
    );
    if text.is_empty() && attachments.is_empty() && !findings {
        return Err(cannot("the text of that prompt has been pruned"));
    }
    if status != "dispatched" {
        return Err(cannot("that prompt didn't start a turn"));
    }
    let cut_run = parse_run(&run).ok_or_else(|| internal(format!("bad run {run}")))?;
    let (mut cut_seq, payload) = written(shared, &id, cut_run, &intent)?;
    let provider = live
        .provider_session
        .clone()
        .ok_or_else(|| cannot("the agent never named its session"))?;
    let own = crate::harness::Prompt {
        action: *prompt,
        run: cut_run,
        seq: cut_seq,
        payload: &payload,
    };
    // One sent as a turn ended started the next: the rest of the turn
    // before, which came after its write, stays.
    let mut started_turn = started_turn;
    if !started_turn
        && !driver.rewinds_afresh()
        && let Some(turn) = driver
            .own_turn(shared, &id, &provider, &own)
            .map_err(|reason| Rejection::CannotRewind { reason })?
    {
        started_turn = true;
        cut_seq = cut_seq.max(turn.from.unwrap_or(0));
    }
    // A native fork needs a turn boundary: from a prompt that joined a
    // running turn, the agent goes back to before the prompt that started
    // it, and is owed that turn up to the prompt. An agent starting afresh
    // gets its history from the timeline cut at the accepted write, even
    // for a steer the agent cleared on interrupt.
    let joined = match started_turn || driver.rewinds_afresh() {
        true => None,
        false => Some(starter(shared, driver, &id, &provider, &items[..at])?),
    };
    let fork_at = match &joined {
        Some(starter) => crate::harness::Prompt {
            action: starter.action,
            run: starter.run,
            seq: starter.seq,
            payload: &starter.payload,
        },
        None => own,
    };
    let resume_at = driver
        .rewind_point(shared, &id, &provider, &fork_at)
        .map_err(|reason| Rejection::CannotRewind { reason })?;
    let (catch_up, carry_from) = match (&joined, &resume_at) {
        (Some(starter), Some(_)) => (
            crate::carry::has_conversation(&items[starter.at..at]),
            Some(starter.action),
        ),
        // Afresh, the agent has none of the conversation kept: a handed
        // over session's, say, rewound to its first prompt, or one the
        // agent compacted since.
        _ => (
            (driver.rewinds_afresh() || resume_at.is_none())
                && crate::carry::has_conversation(&items[..at]),
            None,
        ),
    };
    Ok(Target {
        prompt: *prompt,
        text,
        attachments,
        cut_run,
        cut_seq,
        provider: Some(provider),
        resume_at,
        prompts,
        discarded,
        catch_up,
        carry_from,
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

/// The sequence and bytes the shim accepted for this write.
fn accepted(
    shared: &Shared,
    session: &str,
    run: RunSeq,
    req_id: u128,
) -> Result<Option<(u64, Vec<u8>)>, String> {
    use chasm_run::session_dir::InRecord;
    let mut found = None;
    let mut log = Default::default();
    shared
        .engine()
        .source()
        .visit_in(session, run, &mut log, 0, &mut |record| {
            if let InRecord::Accepted {
                req_id: r,
                obs_seq,
                payload,
                ..
            } = record
                && r == req_id
                && found.is_none()
            {
                found = Some((obs_seq, payload));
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
    /// What it is doing that writes files now, if anything.
    busy: Option<&'static str>,
}

impl Sharing {
    /// Why the files can't be changed under it, if they can't.
    fn refusal(&self) -> Option<String> {
        self.busy
            .map(|busy| format!("“{}” {busy} there", self.title))
    }
}

/// Why the files of the worktree `top` can't be changed now under
/// another session working there, if they can't.
fn busy_there(shared: &Shared, session: &str, top: &Path) -> Result<Option<String>, String> {
    Ok(sharing(shared, session, top)?
        .iter()
        .find_map(Sharing::refusal))
}

/// The checkpoint before `prompt`, or why its files can't be restored. One
/// from before the session moved to another worktree is of the one it left.
fn files(shared: &Shared, session: &str, prompt: ActionId) -> Result<Files, String> {
    if shared
        .with_db(|db| crate::moves::after_prompt(db, session, prompt))
        .map_err(|e| e.to_string())?
    {
        return Err("the session has moved to another worktree since".to_owned());
    }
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
    let tools = crate::worktree::tools(shared)?;
    let reference = crate::checkpoints::reference(session, &prompt.to_string());
    let checkpoint = checkpoint::load(&tools, &top, &reference)?
        .ok_or("the checkpoint before that prompt was deleted")?;
    Ok(Files { top, checkpoint })
}

/// The other sessions whose directory is in `top`: those not archived,
/// and archived ones still doing something there.
fn sharing(shared: &Shared, session: &str, top: &Path) -> Result<Vec<Sharing>, String> {
    let others: Vec<(String, String, Option<String>, bool)> = {
        let db = shared.db();
        let mut stmt = db
            .prepare(
                "SELECT s.session_id, s.cwd, s.current_run, EXISTS (SELECT 1 FROM dispositions d \
                   WHERE d.session_id = s.session_id AND d.kind = 'archived') \
                 FROM sessions s WHERE s.session_id != ?1",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([session], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| e.to_string())?
    };
    let mut out = Vec::new();
    for (id, cwd, run, archived) in others {
        let inside =
            chasm_core::os::canonicalize(Path::new(&cwd)).is_ok_and(|cwd| cwd.starts_with(top));
        if !inside {
            continue;
        }
        let live = shared.engine().live(&id)?;
        let (going_out, stopping) = shared
            .with_db(|db| {
                let going_out = match &run {
                    Some(run) => crate::scheduler::in_flight(db, &id, run, live.last_turn)?,
                    None => false,
                };
                Ok::<_, rusqlite::Error>((going_out, crate::stop::pending(db, &id)?.is_some()))
            })
            .map_err(|e| e.to_string())?;
        let busy = if matches!(live.turn, TurnState::Running { .. }) || going_out {
            Some("is running a turn")
        } else if live.tasks.iter().any(|t| t.status == TaskStatus::Running) {
            Some("has a background task running")
        } else if stopping {
            Some("is stopping")
        } else {
            None
        };
        if archived && busy.is_none() {
            continue;
        }
        out.push(Sharing {
            title: shared
                .with_db(|db| crate::command::shown_title(db, &id, &live))
                .unwrap_or_else(|| chasm_model::UNTITLED.to_owned()),
            busy,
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
        if let Some(busy) = busy_there(shared, &id, &files.top).map_err(cannot)? {
            return Err(cannot(busy));
        }
        Some(files)
    } else {
        None
    };
    Ok(Prepared { target, files })
}

/// What recording a rewind writes: its prompt, the cut, and how the agent
/// goes on, with the run that was current.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Plan {
    prompt: ActionId,
    text: String,
    attachments: Vec<Attachment>,
    cut_run: RunSeq,
    cut_seq: u64,
    after_run: RunSeq,
    provider: Option<String>,
    resume_at: Option<String>,
    discarded: Vec<ActionId>,
    catch_up: bool,
    #[serde(default)]
    carry_from: Option<ActionId>,
}

impl Plan {
    pub(crate) fn new(t: &Target, after_run: RunSeq) -> Self {
        Self {
            prompt: t.prompt,
            text: t.text.clone(),
            attachments: t.attachments.clone(),
            cut_run: t.cut_run,
            cut_seq: t.cut_seq,
            after_run,
            provider: t.provider.clone(),
            resume_at: t.resume_at.clone(),
            discarded: t.discarded.clone(),
            catch_up: t.catch_up,
            carry_from: t.carry_from,
        }
    }
}

/// What a rewind did to the files of the worktree `top`: how they ended
/// up, and the ref keeping what they were, to undo it by.
pub(crate) struct OnFiles<'a> {
    pub files: &'a RewoundFiles,
    pub top: Option<&'a str>,
    pub undo_ref: Option<&'a str>,
}

/// Records rewind `action` of `session` as `plan` says in `tx`, with what
/// it did to the files, and puts the prompt into the draft.
pub(crate) fn record(
    tx: &Connection,
    action: ActionId,
    session: &str,
    plan: &Plan,
    on_files: OnFiles<'_>,
    now: i64,
) -> rusqlite::Result<()> {
    let OnFiles {
        files,
        top,
        undo_ref,
    } = on_files;
    tx.execute(
        "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
         cut_run, cut_seq, after_run, provider, resume_at, files, top, undo_ref, created_at, \
         catch_up, discarded, carry_from) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            action.to_string(),
            session,
            plan.prompt.to_string(),
            plan.text,
            plan.cut_run.to_string(),
            plan.cut_seq as i64,
            plan.after_run.to_string(),
            plan.provider,
            plan.resume_at,
            serde_json::to_string(files).expect("files encode"),
            top,
            undo_ref,
            now,
            plan.catch_up,
            serde_json::to_string(&plan.discarded).expect("ids encode"),
            plan.carry_from.map(|a| a.to_string()),
        ],
    )?;
    crate::command::draft_prepend(tx, session, &plan.text, &plan.attachments).map(drop)
}

/// A step of a rewind or an undo on a worktree's files, as
/// `rewind_files` records it while it is under way.
#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub action: ActionId,
    undo: bool,
    pub session: String,
    rewind: ActionId,
    pub top: PathBuf,
    /// The checkpoint the files go to.
    target: String,
    /// The ref keeping what they were.
    keep: String,
    /// A rewind's, to record it by once the files went.
    plan: Option<Plan>,
}

fn step_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Step> {
    let bad = |what: &str| rusqlite::Error::InvalidColumnName(what.to_owned());
    let id = |s: String| s.parse::<ActionId>().map_err(|_| bad("action"));
    let plan: Option<String> = r.get(7)?;
    Ok(Step {
        action: id(r.get(0)?)?,
        undo: r.get::<_, String>(1)? == "undo",
        session: r.get(2)?,
        rewind: id(r.get(3)?)?,
        top: PathBuf::from(r.get::<_, String>(4)?),
        target: r.get(5)?,
        keep: r.get(6)?,
        plan: plan
            .map(|p| serde_json::from_str(&p).map_err(|_| bad("plan")))
            .transpose()?,
    })
}

const STEP_COLUMNS: &str = "action_id, kind, session_id, rewind, top, target, keep, plan";

/// The file step of action `action`, if one is under way.
fn step(db: &Connection, action: ActionId) -> rusqlite::Result<Option<Step>> {
    db.query_row(
        &format!("SELECT {STEP_COLUMNS} FROM rewind_files WHERE action_id = ?1"),
        [action.to_string()],
        step_row,
    )
    .optional()
}

/// Whether a file step of `session`'s is under way: until it ends, the
/// session's rewinds stay as they are.
pub(crate) fn stepping(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM rewind_files WHERE session_id = ?1)",
        [session],
        |r| r.get(0),
    )
}

/// Whether a file step is under way in `dir`, a directory in it, or one
/// above it: a worktree removal there waits for it.
pub(crate) fn stepping_in(db: &Connection, dir: &Path) -> rusqlite::Result<bool> {
    let mut stmt = db.prepare_cached("SELECT top FROM rewind_files")?;
    let tops = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tops
        .iter()
        .map(Path::new)
        .any(|top| top.starts_with(dir) || dir.starts_with(top)))
}

/// Counts the file steps begun and ended by the directory they put files
/// back in, so a read of a worktree's files can tell whether one began or
/// ended meanwhile: [`stepping_in`] sees only a step under way.
#[derive(Default)]
pub(crate) struct Steps(Mutex<BTreeMap<PathBuf, u64>>);

impl Steps {
    /// The count of file steps begun and ended in or around `dir`, as
    /// [`stepping_in`] matches them.
    pub(crate) fn count(&self, dir: &Path) -> u64 {
        (self.0.lock().unwrap().iter())
            .filter(|(top, _)| top.starts_with(dir) || dir.starts_with(top))
            .map(|(_, n)| n)
            .sum()
    }

    fn stepped(&self, top: &Path) {
        *self.0.lock().unwrap().entry(top.to_owned()).or_default() += 1;
    }
}

fn insert_step(steps: &Steps, tx: &Connection, step: &Step, now: i64) -> rusqlite::Result<()> {
    steps.stepped(&step.top);
    tx.execute(
        "INSERT INTO rewind_files (action_id, kind, session_id, rewind, top, target, keep, \
         plan, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            step.action.to_string(),
            if step.undo { "undo" } else { "rewind" },
            step.session,
            step.rewind.to_string(),
            step.top.to_string_lossy(),
            step.target,
            step.keep,
            step.plan
                .as_ref()
                .map(|p| serde_json::to_string(p).expect("plan encodes")),
            now,
        ],
    )
    .map(drop)
}

fn delete_step(steps: &Steps, tx: &Connection, action: ActionId) -> rusqlite::Result<()> {
    let top: Option<String> = tx
        .query_row(
            "SELECT top FROM rewind_files WHERE action_id = ?1",
            [action.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(top) = top {
        steps.stepped(Path::new(&top));
    }
    tx.execute(
        "DELETE FROM rewind_files WHERE action_id = ?1",
        [action.to_string()],
    )
    .map(drop)
}

/// Starts rewind `action` of `session` as `plan` says, putting `files`
/// back first: records the step in `tx`, for [`finish`] to take once it
/// commits.
pub(crate) fn begin(
    steps: &Steps,
    tx: &Connection,
    action: ActionId,
    session: &str,
    plan: Plan,
    files: &Files,
    now: i64,
) -> rusqlite::Result<()> {
    let step = Step {
        action,
        undo: false,
        session: session.to_owned(),
        rewind: action,
        top: files.top.clone(),
        target: files.checkpoint.reference.clone(),
        keep: undo_ref(session, action),
        plan: Some(plan),
    };
    insert_step(steps, tx, &step, now)
}

/// After rewind `action` committed: has the session projected again, or,
/// if its files go back first, does that on a thread of its own.
pub(crate) fn applied(shared: &Arc<Shared>, session: &str, action: ActionId, files: bool) {
    if !files {
        crate::kill_point("rewind-recorded");
        shared.engine().rewound(session);
        moved_in(shared, session);
        return;
    }
    let shared = shared.clone();
    let started = std::thread::Builder::new()
        .name("chasmd-rewind".into())
        .spawn(move || finish(&shared, action));
    if let Err(e) = started {
        eprintln!("chasmd: rewind {action}: cannot start putting the files back: {e}");
    }
}

/// Puts the files of rewind `action` back, then records the rewind with
/// how that went and ends its step, in one transaction. A crash before it
/// commits leaves the step for [`recover`]: the copy of the files found
/// first is kept, and the files go to the checkpoint again.
pub(crate) fn finish(shared: &Shared, action: ActionId) {
    let step = match step(&shared.db(), action) {
        Ok(Some(step)) => step,
        Ok(None) => return,
        Err(e) => {
            eprintln!("chasmd: rewind {action}: cannot read its step: {e}");
            return;
        }
    };
    let Some(plan) = &step.plan else {
        eprintln!("chasmd: rewind {action}: its step has no plan");
        return;
    };
    let (files, undo) = match restore_retrying(shared, &step, plan.after_run) {
        Ok(paths) => (RewoundFiles::Restored { paths }, Some(step.keep.as_str())),
        Err(Unrestored::AsWere(message)) => {
            eprintln!(
                "chasmd: session {}: rewind {action}: {message}",
                step.session
            );
            (
                RewoundFiles::Failed {
                    message: message.message,
                },
                None,
            )
        }
        Err(Unrestored::Unfinished(message)) => {
            // The step stays, and its fence: the files may be changed, and
            // the next start tries again from the copy kept.
            eprintln!(
                "chasmd: session {}: rewind {action}: {message}; it is tried again when chasmd \
                 starts again",
                step.session
            );
            return;
        }
    };
    let top = step.top.to_string_lossy();
    let done = shared.with_db(|db| {
        let tx = db.unchecked_transaction()?;
        record(
            &tx,
            action,
            &step.session,
            plan,
            OnFiles {
                files: &files,
                top: Some(&top),
                undo_ref: undo,
            },
            now_ms(),
        )?;
        // The files are as they were: nothing to keep.
        if undo.is_none() {
            drop_refs(&tx, &step.top, std::slice::from_ref(&step.keep))?;
        }
        delete_step(&shared.steps, &tx, action)?;
        tx.commit()
    });
    if let Err(e) = done {
        eprintln!(
            "chasmd: session {}: cannot record rewind {action}: {e}; it is finished when chasmd \
             starts again",
            step.session
        );
        return;
    }
    crate::kill_point("rewind-recorded");
    delete_dropped(shared);
    shared.engine().rewound(&step.session);
    // The draft has the prompt.
    shared.engine().control_changed(&step.session);
    // Prompts the fence held back go.
    shared.engine().poke_all();
    moved_in(shared, &step.session);
}

/// Has clients showing the changes of a worktree `session` has turns in
/// read them again, once a rewind or undo of it committed: its turns
/// changed, and a read during its step was refused.
fn moved_in(shared: &Shared, session: &str) {
    match crate::checkpoints::tops(&shared.db(), session) {
        Ok(tops) => tops.iter().for_each(|top| shared.watches.changed(top)),
        Err(e) => eprintln!("chasmd: session {session}: cannot read its worktrees: {e}"),
    }
}

/// The ref keeping the files a rewind or its undo found.
fn undo_ref(session: &str, action: ActionId) -> String {
    format!("{}undo-{action}", crate::checkpoints::prefix(session))
}

/// Puts the files of a rewind's `step` back once run `run`, which it
/// stopped, has ended with nothing left of it, and if no other session
/// works there now; returns how many paths changed: those from the files
/// it found first to the checkpoint. Sets `changing` once it starts
/// changing the files, the index or the refs.
fn restore_files(
    shared: &Shared,
    step: &Step,
    run: RunSeq,
    changing: &mut bool,
) -> Result<u32, Unrestored> {
    let unfinished = |e: GitError| {
        Unrestored::Unfinished(GitError {
            message: format!("{e}; the files the rewind found are kept in {}", step.keep),
            cut_short: e.cut_short,
        })
    };
    // A copy kept by an attempt cut short holds the only files found
    // first, which may be changed already: a failure keeps it, and the
    // step, so whether there is one is known before anything else. A
    // worktree gone has nothing to put back.
    let there = step
        .top
        .try_exists()
        .map_err(|e| unfinished(e.to_string().into()))?;
    let (tools, found) = match there {
        true => {
            let tools = crate::worktree::tools(shared).map_err(|e| unfinished(e.into()))?;
            let found = checkpoint::load(&tools, &step.top, &step.keep).map_err(unfinished)?;
            (Ok(tools), found)
        }
        false => (crate::worktree::tools(shared), None),
    };
    let had_copy = found.is_some();
    let as_were = |e: GitError| match had_copy {
        true => unfinished(e),
        false => Unrestored::AsWere(GitError {
            message: format!("{e}; the files are as they were"),
            cut_short: e.cut_short,
        }),
    };
    let uncut = |e: String| as_were(e.into());
    ended(shared, &step.session, run).map_err(uncut)?;
    if let Some(busy) = busy_there(shared, &step.session, &step.top).map_err(uncut)? {
        return Err(uncut(busy));
    }
    crate::kill_point("rewind-files");
    let tools = tools.map_err(uncut)?;
    let Some(target) = checkpoint::load(&tools, &step.top, &step.target).map_err(as_were)? else {
        let gone = "the checkpoint before that prompt was deleted";
        // An attempt cut short may have changed the files: they go back
        // to the copy, or the step would wait on a checkpoint that won't
        // come back.
        *changing = found.is_some();
        return Err(match &found {
            Some(found) => match checkpoint::put_back(&tools, &step.top, found) {
                Ok(()) => Unrestored::AsWere(format!("{gone}; the files are as they were").into()),
                Err(e) => unfinished(GitError {
                    message: format!("{gone}, and the files found can't go back: {e}"),
                    cut_short: e.cut_short,
                }),
            },
            None => uncut(gone.into()),
        });
    };
    // Counted before anything changes: from the copy, which holds the
    // files found first, or else from the files.
    let paths = match &found {
        Some(found) => checkpoint::changes(&tools, &step.top, found, &target).map_err(as_were)?,
        None => {
            checkpoint::preview(&tools, &step.top, &target)
                .map_err(|e| {
                    as_were(GitError {
                        message: e.to_string(),
                        cut_short: e.cut_short(),
                    })
                })?
                .paths
        }
    };
    *changing = true;
    match checkpoint::restore(&tools, &step.top, &target, &step.keep, now_ms()) {
        Ok(_) => {}
        Err(e @ Unavailable::Unfinished { .. }) => {
            return Err(Unrestored::Unfinished(e.to_string().into()));
        }
        // The restore says the files are as they were if it changed them.
        Err(e) if had_copy => {
            return Err(unfinished(GitError {
                message: e.to_string(),
                cut_short: e.cut_short(),
            }));
        }
        Err(e) => {
            return Err(Unrestored::AsWere(GitError {
                message: e.to_string(),
                cut_short: e.cut_short(),
            }));
        }
    }
    crate::kill_point("rewind-restored");
    Ok(paths.len() as u32)
}

/// How long to wait before each further try of a rewind's files whose git
/// was cut short from outside.
const RETRY_AFTER: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(1)];

/// [`restore_files`], tried again after each of [`RETRY_AFTER`] while it
/// failed before changing anything, at a git cut short from outside:
/// killed by a signal, or not started for want of processes or memory.
/// Up to there it changes neither the files, the index nor the refs, so
/// a try can run again as it was. A git that failed of itself would fail
/// again, and a failure once the files were being changed is left as it
/// is.
fn restore_retrying(shared: &Shared, step: &Step, run: RunSeq) -> Result<u32, Unrestored> {
    let mut waits = RETRY_AFTER.into_iter();
    loop {
        let mut changing = false;
        let restored = restore_files(shared, step, run, &mut changing);
        let Err(Unrestored::AsWere(failure) | Unrestored::Unfinished(failure)) = &restored else {
            return restored;
        };
        if changing || !failure.cut_short {
            return restored;
        }
        let message = &failure.message;
        let Some(wait) = waits.next() else {
            return restored;
        };
        eprintln!(
            "chasmd: session {}: rewind {}: {message}; git was cut short, trying again in {wait:?}",
            step.session, step.action
        );
        std::thread::sleep(wait);
    }
}

/// Why a rewind's files weren't put back.
enum Unrestored {
    /// They are as they were.
    AsWere(GitError),
    /// They may be changed; the copy kept holds them as they were.
    Unfinished(GitError),
}

/// How long the run a rewind stops gets to end before its files go back.
const STOP_TIMEOUT: Duration = Duration::from_secs(60);

/// Waits until run `run` of `session` has ended, its stop if it has one
/// has completed, and nothing is left of it: its background tasks write
/// files until then.
fn ended(shared: &Shared, session: &str, run: RunSeq) -> Result<(), String> {
    let id = run.to_string();
    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        let (ended, stopping) = shared
            .with_db(|db| {
                Ok::<_, rusqlite::Error>((
                    crate::seal::ended(db, session, &id)?.is_some(),
                    crate::stop::unfinished(db, session, &id)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        if ended && !stopping && crate::stop::leftovers(shared, session, &id)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the agent didn't stop in {}s",
                STOP_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The file steps a previous chasmd left, read before this one admits
/// actions, so none of its own is taken for one.
pub(crate) fn left(shared: &Shared) -> Vec<Step> {
    let steps: rusqlite::Result<Vec<Step>> = shared.with_db(|db| {
        db.prepare(&format!("SELECT {STEP_COLUMNS} FROM rewind_files"))?
            .query_map([], step_row)?
            .collect()
    });
    steps.unwrap_or_else(|e| {
        eprintln!("chasmd: cannot read the rewinds under way: {e}");
        Vec::new()
    })
}

/// Takes up the file `steps` a previous chasmd left ([`left`]): a rewind's
/// is finished, as it was acknowledged; an undo's is rolled back, as it
/// wasn't.
pub(crate) fn recover(shared: &Arc<Shared>, steps: Vec<Step>) {
    for step in steps {
        match step.undo {
            true => roll_back(shared, &step),
            false => applied(shared, &step.session, step.action, true),
        }
    }
}

/// Puts the files an undo's `step` was putting back as they were before
/// it, and ends the step. If they can't be, the log says where they are
/// kept, and the step ends all the same: a fence nothing lifts would hold
/// the worktree for good.
fn roll_back(shared: &Shared, step: &Step) {
    let back = crate::worktree::tools(shared).and_then(|tools| {
        // A worktree removed since has no files to put back.
        if !step.top.exists() {
            return Ok(());
        }
        // Without the copy, git never touched the files.
        if let Some(found) = checkpoint::load(&tools, &step.top, &step.keep)? {
            checkpoint::put_back(&tools, &step.top, &found)?;
            checkpoint::delete(&tools, &step.top, std::slice::from_ref(&step.keep))?;
        }
        Ok(())
    });
    if let Err(e) = back {
        eprintln!(
            "chasmd: session {}: undo {} was cut short and its files can't be put back as they \
             were: {e}; they are kept in {}",
            step.session, step.action, step.keep
        );
    }
    if let Err(e) = shared.with_db(|db| delete_step(&shared.steps, db, step.action)) {
        eprintln!("chasmd: undo {}: cannot end its step: {e}", step.action);
    }
    shared.engine().poke_all();
    moved_in(shared, &step.session);
}

/// Files an undo put back before its transaction.
#[derive(Clone, Debug)]
pub(crate) struct PutBack {
    step: Step,
    /// The files it replaced are those the rewind left.
    unchanged: bool,
}

/// Why a prompt that was queued when its rewind was undone waits.
const QUEUED_AT_UNDO: &str = "the rewind was undone before it went out. Send now sends it to the \
                              conversation as it was before the rewind";

/// What undoing a rewind leaves to do after its transaction: the refs of
/// the files it put back to go.
pub(crate) struct Undone {
    put_back: Option<PutBack>,
}

/// The latest rewind of `session`, if it is `rewind` and can be undone:
/// no prompt went to the agent since. One still queued that couldn't go,
/// as its resume was blocked, is no obstacle: it stays queued ([`undo`]).
fn undoable(
    tx: &Connection,
    session: &str,
    rewind: ActionId,
) -> rusqlite::Result<Result<Row, Rejection>> {
    let cannot = |reason: &str| {
        Ok(Err(Rejection::CannotRewind {
            reason: format!("the rewind can't be undone: {reason}"),
        }))
    };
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
        return match known {
            true => cannot("the session was rewound again since"),
            false => Ok(Err(Rejection::NotFound {})),
        };
    }
    // The files it found are of a worktree the session has left.
    if matches!(latest.files, RewoundFiles::Restored { .. })
        && (crate::moves::of_session(tx, session)?.iter()).any(|m| m.at_ms >= latest.created_at)
    {
        return cannot("the session moved to another worktree since");
    }
    let current: Option<String> = tx
        .query_row(
            "SELECT current_run FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if current != Some(latest.after_run.to_string()) {
        return cannot("a prompt was sent since");
    }
    let (queued, going): (bool, bool) = tx.query_row(
        "SELECT COUNT(*) > 0, COUNT(resume_from) > 0 FROM prompts \
         WHERE session_id = ?1 AND status = 'queued'",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if queued && (going || crate::command::resume_blocked(tx, session)?.is_none()) {
        return cannot("a queued prompt is about to go to the agent. Remove it first");
    }
    // The conversation it went back from is free for another session to
    // continue while the rewind stands; once one has, it is that one's.
    if let Some(provider) = &latest.provider {
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM provider_sessions WHERE provider_session_id = ?1 \
             AND session_id <> ?2)",
            params![provider, session],
            |r| r.get(0),
        )?;
        if taken {
            return cannot("another session goes on with the conversation since");
        }
    }
    Ok(Ok(latest))
}

/// Puts back the files rewind `rewind` of `session` found, for undo
/// `action`, if it restored them and can be undone; else leaves the undo
/// to its transaction. The step is recorded first, so a crash before the
/// undo commits has it rolled back ([`recover`]); a failure rolls back at
/// once and refuses the undo.
pub(crate) fn put_back(
    shared: &Shared,
    action: ActionId,
    session: SessionId,
    rewind: ActionId,
) -> Result<Option<PutBack>, Rejection> {
    let id = session.to_string();
    let internal = |message: String| Rejection::Internal { message };
    let started = || -> rusqlite::Result<Result<Option<(Step, String)>, Rejection>> {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // This undo, sent again while it is under way or left to roll
        // back: it answers once that is done.
        if step(&tx, action)?.is_some() {
            return Ok(Err(Rejection::InProgress {}));
        }
        if stepping(&tx, &id)? {
            return Ok(Err(Rejection::WorktreeBusy {}));
        }
        let latest = match undoable(&tx, &id, rewind)? {
            Ok(latest) => latest,
            // Refused by its transaction the same way.
            Err(_) => return Ok(Ok(None)),
        };
        let (RewoundFiles::Restored { .. }, Some(top), Some(kept)) =
            (&latest.files, &latest.top, &latest.undo_ref)
        else {
            return Ok(Ok(None));
        };
        let prompt: String = tx.query_row(
            "SELECT prompt_action FROM session_rewinds WHERE action_id = ?1",
            [rewind.to_string()],
            |r| r.get(0),
        )?;
        // Nothing else changes the files there meanwhile.
        if crate::removal::fenced(&tx, Path::new(top))?
            || crate::worktree::running_in(&shared.worktree_ops, &tx, Path::new(top))?
        {
            return Ok(Err(Rejection::WorktreeBusy {}));
        }
        let step = Step {
            action,
            undo: true,
            session: id.clone(),
            rewind,
            top: PathBuf::from(top),
            target: kept.clone(),
            keep: undo_ref(&id, action),
            plan: None,
        };
        insert_step(&shared.steps, &tx, &step, now_ms())?;
        tx.commit()?;
        Ok(Ok(Some((
            step,
            crate::checkpoints::reference(&id, &prompt),
        ))))
    };
    let Some((step, restored)) = started().map_err(|e| internal(e.to_string()))?? else {
        return Ok(None);
    };
    let put = || -> Result<bool, Unrestored> {
        let as_were = |e: GitError| Unrestored::AsWere(e);
        let uncut = |e: String| as_were(e.into());
        // A session there that went on before the fence went up.
        if let Some(busy) = busy_there(shared, &id, &step.top).map_err(uncut)? {
            return Err(uncut(busy));
        }
        let tools = crate::worktree::tools(shared).map_err(uncut)?;
        let found = checkpoint::load(&tools, &step.top, &step.target)
            .map_err(as_were)?
            .ok_or_else(|| uncut("the files the rewind found were deleted".into()))?;
        let left = checkpoint::load(&tools, &step.top, &restored).map_err(as_were)?;
        let replaced = match checkpoint::restore(&tools, &step.top, &found, &step.keep, now_ms()) {
            Ok(replaced) => replaced,
            Err(e @ Unavailable::Unfinished { .. }) => {
                return Err(Unrestored::Unfinished(e.to_string().into()));
            }
            Err(e) => return Err(uncut(e.to_string())),
        };
        Ok(left.is_some_and(|l| {
            (&l.index_tree, &l.work_tree) == (&replaced.index_tree, &replaced.work_tree)
        }))
    };
    match put() {
        Ok(unchanged) => {
            crate::kill_point("undo-files");
            Ok(Some(PutBack { step, unchanged }))
        }
        Err(Unrestored::AsWere(message)) => {
            eprintln!("chasmd: session {id}: undo {action}: cannot put the files back: {message}");
            // They are as they were: nothing to keep, and the step ends.
            let gone = crate::worktree::tools(shared).and_then(|tools| {
                Ok(checkpoint::delete(
                    &tools,
                    &step.top,
                    std::slice::from_ref(&step.keep),
                )?)
            });
            if let Err(e) = gone {
                eprintln!("chasmd: cannot delete {}: {e}", step.keep);
            }
            if let Err(e) = shared.with_db(|db| delete_step(&shared.steps, db, action)) {
                eprintln!("chasmd: undo {action}: cannot end its step: {e}");
            }
            shared.engine().poke_all();
            moved_in(shared, &id);
            Err(Rejection::CannotRewind {
                reason: format!("the files can't be put back: {message}"),
            })
        }
        Err(Unrestored::Unfinished(message)) => {
            // The step stays, and its fence, for the next start to put
            // the files as they were.
            eprintln!("chasmd: session {id}: undo {action}: {message}");
            Err(Rejection::CannotRewind {
                reason: format!(
                    "the files can't be put back: {message}; they go back as they were when \
                     chasmd starts again"
                ),
            })
        }
    }
}

/// Undoes an undo [`put_back`] files for, that didn't commit.
pub(crate) fn put_back_abandoned(shared: &Shared, put_back: &PutBack) {
    roll_back(shared, &put_back.step);
}

/// Deletes rewind `rewind` of `session` in `tx`, if it can be undone
/// ([`undoable`]), with the files `put_back` put back for it. A prompt
/// queued since was written for the conversation as rewound, so it doesn't
/// go to the whole one by itself: it stays queued, and the chat says so.
pub(crate) fn undo(
    steps: &Steps,
    tx: &Connection,
    session: &str,
    rewind: ActionId,
    put_back: Option<PutBack>,
) -> rusqlite::Result<Result<Undone, Rejection>> {
    if stepping(tx, session)? && put_back.is_none() {
        return Ok(Err(Rejection::WorktreeBusy {}));
    }
    let latest = match undoable(tx, session, rewind)? {
        Ok(latest) => latest,
        Err(reason) => return Ok(Err(reason)),
    };
    // Files it restored go back only with the undo's step.
    let restored =
        matches!(latest.files, RewoundFiles::Restored { .. }) && latest.undo_ref.is_some();
    if restored != put_back.is_some() {
        return Ok(Err(Rejection::CannotRewind {
            reason: "the rewind changed meanwhile. Try again".to_owned(),
        }));
    }
    // The prompt leaves the draft again, unless it was edited there.
    let sent: Option<(String, String)> = tx
        .query_row(
            "SELECT p.text, p.attachments FROM session_rewinds r \
             JOIN prompts p ON p.action_id = r.prompt_action WHERE r.action_id = ?1",
            [rewind.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    tx.execute(
        "DELETE FROM session_rewinds WHERE action_id = ?1",
        [rewind.to_string()],
    )?;
    if let Some(PutBack { step, unchanged }) = &put_back {
        delete_step(steps, tx, step.action)?;
        // What the undo replaced goes only if it is what the rewind left;
        // otherwise it is the only copy of the changes made since.
        let mut refs = vec![step.target.clone()];
        if *unchanged {
            refs.push(step.keep.clone());
        }
        drop_refs(tx, &step.top, &refs)?;
    }
    let attachments = sent.map_or_else(Vec::new, |(text, attachments)| {
        drafted_attachments(&latest.prompt_text, text, &attachments)
    });
    crate::command::draft_unprepend(tx, session, &latest.prompt_text, &attachments)?;
    tx.execute(
        "INSERT INTO resume_attempts (session_id, from_run, check_result, detail, created_at) \
         SELECT ?1, ?2, 'unavailable', ?3, ?4 WHERE EXISTS \
         (SELECT 1 FROM prompts WHERE session_id = ?1 AND status = 'queued')",
        params![
            session,
            latest.after_run.to_string(),
            QUEUED_AT_UNDO,
            now_ms()
        ],
    )?;
    Ok(Ok(Undone { put_back }))
}

/// The attachments a rewind that drafted `drafted` put into the draft for
/// the prompt sent as `text` with `attachments` (JSON): with a note's
/// layouts on its crops ([`crate::attach::editable`]), unless the rewind
/// drafted the prompt as it was sent.
fn drafted_attachments(drafted: &str, text: String, attachments: &str) -> Vec<Attachment> {
    let sent = crate::attach::from_json(attachments);
    if text == drafted {
        sent
    } else {
        crate::attach::editable(text, sent).1
    }
}

/// After the undo of a rewind committed: has the session projected
/// again, and prompts the fence held back go. No row names the rewind's
/// undo ref any more, and it goes. So does the one the undo kept of the
/// files it found, unless they changed since the rewind: then it stays,
/// and the log names it.
pub(crate) fn undone(shared: &Shared, session: &str, undone: Undone) {
    if let Some(PutBack {
        step,
        unchanged: false,
    }) = &undone.put_back
    {
        eprintln!(
            "chasmd: session {session}: the files changed after the rewind; what the undo \
             replaced is kept in {}",
            step.keep
        );
    }
    crate::kill_point("undo-recorded");
    delete_dropped(shared);
    shared.engine().rewound(session);
    shared.engine().poke_all();
    moved_in(shared, session);
}

/// Records, in the transaction letting go of them, that `refs` of the
/// repository of the worktree `top` are no longer needed, for
/// [`delete_dropped`] to delete.
fn drop_refs(tx: &Connection, top: &Path, refs: &[String]) -> rusqlite::Result<()> {
    let mut stmt =
        tx.prepare_cached("INSERT OR IGNORE INTO dropped_refs (top, ref) VALUES (?1, ?2)")?;
    for reference in refs {
        stmt.execute(params![top.to_string_lossy(), reference])?;
    }
    Ok(())
}

/// Deletes the refs [`drop_refs`] recorded, and their rows once they are
/// gone; returns how many were deleted. Those of a worktree removed by
/// chasm are deleted with its others ([`crate::checkpoints::forget_worktree`]);
/// those of one gone otherwise are forgotten. What fails is logged and
/// tried again on the next call.
pub(crate) fn delete_dropped(shared: &Shared) -> u64 {
    let rows: rusqlite::Result<Vec<(String, String)>> = shared.with_db(|db| {
        db.prepare("SELECT top, ref FROM dropped_refs ORDER BY top")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    });
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("chasmd: cannot read the refs to delete: {e}");
            return 0;
        }
    };
    let mut by_top: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (top, reference) in rows {
        by_top.entry(top).or_default().push(reference);
    }
    let mut deleted = 0;
    for (top, refs) in by_top {
        let there = Path::new(&top).exists();
        if there {
            let gone = crate::worktree::tools(shared)
                .and_then(|tools| Ok(checkpoint::delete(&tools, Path::new(&top), &refs)?));
            if let Err(e) = gone {
                eprintln!("chasmd: cannot delete {refs:?} in {top}: {e}");
                continue;
            }
        }
        let forgotten = shared.with_db(|db| {
            let tx = db.unchecked_transaction()?;
            for reference in &refs {
                tx.execute(
                    "DELETE FROM dropped_refs WHERE top = ?1 AND ref = ?2",
                    params![top, reference],
                )?;
            }
            tx.commit()
        });
        match forgotten {
            Ok(()) if there => deleted += refs.len() as u64,
            Ok(()) => {}
            Err(e) => eprintln!("chasmd: cannot forget the refs deleted in {top}: {e}"),
        }
    }
    deleted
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
                    Rejection::Unsupported {} => "a side chat can't be rewound".to_owned(),
                    other => format!("{other:?}"),
                }),
                files: RewindFiles::Unavailable {
                    reason: String::new(),
                },
                tasks: Vec::new(),
                context: false,
                joined_turn: false,
            });
        }
    };
    let id = session.to_string();
    let files = match files(shared, &id, target.prompt) {
        Err(reason) => RewindFiles::Unavailable { reason },
        Ok(files) => {
            let tools = crate::worktree::tools(shared).map_err(internal)?;
            match checkpoint::preview(&tools, &files.top, &files.checkpoint) {
                Err(e) => RewindFiles::Unavailable {
                    reason: e.to_string(),
                },
                Ok(preview) => {
                    let sharing = sharing(shared, &id, &files.top).map_err(internal)?;
                    match sharing.iter().find_map(Sharing::refusal) {
                        Some(reason) => RewindFiles::Unavailable { reason },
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
        context: target.catch_up && target.carry_from.is_none(),
        joined_turn: target.catch_up && target.carry_from.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A step begun or ended in a worktree, or around it, moves its count;
    /// one in another worktree doesn't.
    #[test]
    fn steps_count_by_the_worktree_they_touch() {
        let root = Path::new("/steps-test/proj");
        let (here, inside, other) = (root.join("w"), root.join("w/sub"), root.join("v"));
        let steps = Steps::default();
        let before = steps.count(&here);
        steps.stepped(&here);
        assert_eq!(steps.count(&here), before + 1);
        steps.stepped(&inside);
        steps.stepped(root);
        assert_eq!(steps.count(&here), before + 3);
        let elsewhere = steps.count(&other);
        steps.stepped(&here);
        assert_eq!(steps.count(&other), elsewhere);
        // Another daemon's steps are its own.
        assert_eq!(Steps::default().count(&here), 0);
    }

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
            carry_from: None,
            created_at: 0,
        }
    }

    /// Once another session continues the conversation a rewind went
    /// back from, undoing the rewind would give both sessions one
    /// conversation, so it is refused.
    #[test]
    fn a_rewind_whose_conversation_another_session_took_isnt_undone() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let (session, other) = ("01JEB6Q9X1Y2Z3A4B5C6D7E8S1", "01JEB6Q9X1Y2Z3A4B5C6D7E8S2");
        for id in [session, other] {
            db.execute(
                "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
                 VALUES (?1, 'p', '/', '1', 0)",
                [id],
            )
            .unwrap();
        }
        let action = rewind(1, 1, 0, 1).action;
        db.execute(
            "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
             cut_run, cut_seq, after_run, provider, files, created_at) \
             VALUES (?1, ?2, 'p', 'text', '1', 0, '1', 'before', '{\"Kept\":{}}', 0)",
            params![action.to_string(), session],
        )
        .unwrap();
        let own = |owner: &str| {
            db.execute(
                "INSERT OR REPLACE INTO provider_sessions (provider_session_id, session_id) \
                 VALUES ('before', ?1)",
                [owner],
            )
            .unwrap();
        };
        own(session);
        assert!(undoable(&db, session, action).unwrap().is_ok());
        own(other);
        assert!(matches!(
            undoable(&db, session, action).unwrap().err(),
            Some(Rejection::CannotRewind { .. })
        ));
    }

    /// Undone, a rewind takes out of the draft the note's crop as it put
    /// it in: with its layout if it drafted only the comment, as sent if
    /// it drafted the note's whole text.
    #[test]
    fn an_undone_rewind_takes_back_a_note_as_it_drafted_it() {
        let layout = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;
        let text = chasm_model::browser_note::wire(
            "tighten card",
            &[Attachment::Image {
                blob: "a".repeat(64).parse().unwrap(),
                media_type: "image/png".into(),
                width: 1,
                height: 1,
                bytes: 1,
                name: Some("browser-note.png".into()),
                layout: Some(layout.into()),
                callouts: None,
            }],
        )
        .into_owned();
        let crop = format!(
            r#"[{{"Image":{{"blob":"{}","media_type":"image/png","width":1,"height":1,"bytes":1,"name":"browser-note.png"}}}}]"#,
            "a".repeat(64)
        );
        let adopted = drafted_attachments("tighten card", text.clone(), &crop);
        assert_eq!(adopted[0].layout(), Some(layout));
        let as_sent = drafted_attachments(&text, text.clone(), &crop);
        assert_eq!(as_sent, crate::attach::from_json(&crop));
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
