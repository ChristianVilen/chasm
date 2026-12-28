//! Starting claimed runs.

use std::path::Path;
use std::sync::Arc;
use std::thread;

use chasm_model::{ActionId, PromptSource, SessionId};
use chasm_protocol::{
    AutomationId, AutomationOutcome, AutomationPause, AutomationPlace, AutomationRunId,
    AutomationRunRow, Rejection, SessionRole,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::store::{self, Definition};
use super::{notices, prompt, tree};
use crate::Shared;
use crate::command::{self, FirstPrompt, NewChat};
use crate::profile::Profile;
use crate::publish::global::GlobalMsg;
use crate::worktree::NotRun;

/// How often a start is begun before chasmd gives up on it.
const ATTEMPTS: u32 = 2;

/// Why a run didn't start.
enum Failed {
    /// It ends as failed, with a stable code and why.
    Run(&'static str, String),
    /// The project's folder, given, is gone: its automation pauses too.
    FolderGone(String),
    /// It is tried again.
    Later(String),
}

impl From<rusqlite::Error> for Failed {
    fn from(e: rusqlite::Error) -> Self {
        Self::Later(e.to_string())
    }
}

/// Starts every claimed run whose automation is still there. One that gets a
/// worktree is started on a thread of its own: making that may take a while.
pub(super) fn claimed(shared: &Arc<Shared>, now: i64) -> Result<(), String> {
    let claimed: Vec<(String, String)> = shared
        .with_db(|db| {
            db.prepare_cached(
                "SELECT r.run_id, r.automation_id FROM automation_runs r \
                 JOIN automations a ON a.automation_id = r.automation_id \
                 WHERE r.session_id IS NULL AND r.ended_ms IS NULL AND a.deleted_ms IS NULL",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()
        })
        .map_err(|e| e.to_string())?;
    for (run, automation) in claimed {
        let (run, automation) = (AutomationRunId(run), AutomationId(automation));
        let place = shared.with_db(|db| store::used(db, &run)).map(|d| d.place);
        if !matches!(place, Ok(AutomationPlace::Worktree)) {
            begin(shared, &automation, &run, now);
        } else if let Some(hold) = tree::Hold::try_begin(shared, &run.0) {
            let shared = shared.clone();
            thread::spawn(move || {
                begin(&shared, &automation, &run, now);
                drop(hold);
            });
        }
    }
    Ok(())
}

/// Starts `run` of `automation`, or ends it as failed.
fn begin(shared: &Arc<Shared>, automation: &AutomationId, run: &AutomationRunId, now: i64) {
    let ended = match start(shared, automation, run, now) {
        Ok(()) => uncount(shared, run),
        Err(Failed::Later(e)) => uncount(shared, run).and(Err(e)),
        Err(Failed::Run(code, message)) => fail(shared, automation, run, code, message, None),
        Err(Failed::FolderGone(path)) => {
            let message = format!("the project's folder {path} is gone");
            let pause = Some(AutomationPause::FolderGone { path });
            fail(
                shared,
                automation,
                run,
                chasm_protocol::FOLDER_GONE,
                message,
                pause,
            )
        }
    };
    if let Err(e) = ended {
        eprintln!(
            "chasmd: automation {}: cannot start its run: {e}",
            automation.0
        );
    }
    super::changed(shared);
}

/// Counts the start just made of `run` for nothing if it is still to be
/// started: only those chasmd died in count.
fn uncount(shared: &Shared, run: &AutomationRunId) -> Result<(), String> {
    shared
        .db()
        .execute(
            "UPDATE automation_runs SET attempts = attempts - 1 \
             WHERE run_id = ?1 AND session_id IS NULL AND ended_ms IS NULL AND attempts > 0",
            [&run.0],
        )
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Whether chasmd died launching the agent of `session`, an automation's
/// run, for the first time, before its process was there.
pub(super) fn cut_off(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sessions s JOIN runs r \
           ON r.session_id = s.session_id AND r.run_id = s.current_run \
           WHERE s.session_id = ?1 AND s.automation_run = 1 AND s.current_run = '1' \
           AND r.end_reason = 'spawn_failed' AND r.end_detail = ?2 \
           AND NOT EXISTS (SELECT 1 FROM stop_intents i WHERE i.session_id = s.session_id))",
        [session, crate::recovery::NEVER_STARTED],
        |r| r.get(0),
    )
}

/// Has the agent of `session` launched again if its launch was
/// [`cut_off`]: whether it was. Its prompt was given to nobody.
pub(crate) fn relaunch(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    if !cut_off(db, session)? {
        return Ok(false);
    }
    eprintln!("chasmd: automation run {session}: its launch was cut off; launching it again");
    db.execute(
        "UPDATE sessions SET current_run = NULL WHERE session_id = ?1 AND current_run = '1'",
        [session],
    )
    .map(|n| n > 0)
}

fn fail(
    shared: &Shared,
    automation: &AutomationId,
    run: &AutomationRunId,
    code: &str,
    message: String,
    pause: Option<AutomationPause>,
) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    // Of this start or of one that was cut off.
    tree::unmake(shared, run);
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql)?;
    let outcome = AutomationOutcome::Failed {
        code: code.to_owned(),
        message,
    };
    let now = crate::now_ms();
    store::end_run(&tx, run, &outcome, now).map_err(sql)?;
    if let Some(why) = pause
        && store::pause(&tx, automation, &why).map_err(sql)?
    {
        notices::paused(&tx, run).map_err(sql)?;
    }
    tx.commit().map_err(sql)
}

fn start(
    shared: &Arc<Shared>,
    automation: &AutomationId,
    run: &AutomationRunId,
    now: i64,
) -> Result<(), Failed> {
    let begun: Option<(u32, AutomationRunRow, Definition)> = shared.with_db(|db| {
        let attempts = db
            .query_row(
                "UPDATE automation_runs SET attempts = attempts + 1 \
                 WHERE run_id = ?1 AND session_id IS NULL AND ended_ms IS NULL \
                 RETURNING attempts",
                [&run.0],
                |r| r.get(0),
            )
            .optional()?;
        let Some((attempts, row)) = attempts.zip(store::run(db, run)?) else {
            return Ok(None);
        };
        Ok::<_, rusqlite::Error>(Some((attempts, row, store::used(db, run)?)))
    })?;
    let Some((attempts, run_row, used)) = begun else {
        return Ok(());
    };
    if attempts > ATTEMPTS {
        let why = "chasm stopped twice while it was starting the run";
        return Err(Failed::Run("start_interrupted", why.into()));
    }
    let root = super::root_of(shared, &used.project)?;
    let root =
        root.ok_or_else(|| Failed::Run("project_gone", "the project no longer exists".into()))?;
    if !Path::new(&root).is_dir() {
        return Err(Failed::FolderGone(root));
    }
    let profile = crate::profile::of_project(shared, &used.project)
        .map_err(|reason| Failed::Run("profile", reason))?;
    crate::harness::startable(used.harness, &profile)
        .map_err(|e| Failed::Run("harness_unavailable", e.reason))?;
    let earlier = shared.with_db(|db| {
        let runs = store::ended_runs(db, automation)?;
        prompt::earlier(db, &runs)
    })?;
    let (text, source) = prompt::compose(automation, &used, &run_row, earlier, now);
    if !super::fits(shared, used.harness, &profile, &text) {
        return Err(Failed::Run(
            "prompt_too_long",
            "the prompt is too long".into(),
        ));
    }
    let dir = match used.place {
        AutomationPlace::Checkout => root,
        AutomationPlace::Worktree => tree::make(shared, run, &used, now)
            .map_err(|e| match e {
                NotRun::Busy(why) => Failed::Later(why),
                NotRun::Failed(why) => Failed::Run(
                    "worktree_failed",
                    format!("chasm couldn't make its worktree: {why}"),
                ),
            })?
            .to_string_lossy()
            .into_owned(),
    };
    let opened = open_chat(shared, run, &used, &profile, &dir, (&text, source), now);
    if used.place == AutomationPlace::Worktree && !matches!(opened, Ok(Some(_))) {
        tree::unmake(shared, run);
    }
    let Some(session) = opened? else {
        return Ok(());
    };
    crate::kill_point("automation-started");
    eprintln!(
        "chasmd: automation {}: run {} is chat {session}",
        automation.0, run.0
    );
    shared.publish(GlobalMsg::Session(session));
    shared.poke(&session.to_string());
    Ok(())
}

/// Makes the chat of `run` in `dir` with its first prompt, which marks the
/// run as started; `None` if it isn't to start any more, or not in
/// `profile`.
fn open_chat(
    shared: &Shared,
    run: &AutomationRunId,
    used: &Definition,
    profile: &Profile,
    dir: &str,
    (text, source): (&str, PromptSource),
    now: i64,
) -> Result<Option<SessionId>, Failed> {
    let allocated = command::allocate(shared, dir, profile).map_err(|e| match e {
        Rejection::NotFound {} if used.place == AutomationPlace::Checkout => {
            Failed::FolderGone(dir.to_owned())
        }
        e => Failed::Later(format!("{e:?}")),
    })?;
    let session = allocated.0;
    let made = || -> rusqlite::Result<bool> {
        let config = shared.settings.config();
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let wanted: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM automation_runs r \
               JOIN automations a ON a.automation_id = r.automation_id \
               WHERE r.run_id = ?1 AND r.session_id IS NULL AND r.ended_ms IS NULL \
               AND a.deleted_ms IS NULL)",
            [&run.0],
            |r| r.get(0),
        )?;
        // The project moved to another profile meanwhile: begun again.
        let same_profile = crate::profile::of_project_in(&tx, &config, &used.project)
            .is_ok_and(|p| p.id == profile.id);
        if !wanted || !same_profile {
            return Ok(false);
        }
        command::create_chat(
            &tx,
            now,
            NewChat {
                allocated: &allocated,
                role: SessionRole::AutomationRun {},
                harness: used.harness,
                ask_approvals: false,
                mode: Some(used.mode),
                model: used.model.as_deref(),
                effort: used.effort.as_deref(),
                prompt: FirstPrompt {
                    action_id: ActionId(ulid::Ulid::generate()),
                    text,
                    attachments: &[],
                    from: Some(source),
                },
            },
        )?;
        // Named for its automation, whatever its agent calls it.
        tx.execute(
            "UPDATE sessions SET renamed = ?2, title_claimed = 1 WHERE session_id = ?1",
            params![session.to_string(), used.name],
        )?;
        tx.execute(
            "UPDATE automation_runs SET session_id = ?2 WHERE run_id = ?1",
            params![run.0, session.to_string()],
        )?;
        tx.commit()?;
        Ok(true)
    }();
    match made {
        Ok(true) => Ok(Some(session)),
        Ok(false) => {
            command::unallocate(shared, session);
            Ok(None)
        }
        Err(e) => {
            command::unallocate(shared, session);
            Err(e.into())
        }
    }
}
