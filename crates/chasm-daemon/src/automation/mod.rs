//! Automations: a saved prompt with a schedule, each run of which is a new
//! chat of its own ([`SessionRole::AutomationRun`](chasm_protocol::SessionRole)).
//!
//! The deadline thread ([`crate::schedule`]) keeps the time ([`clock`]): a
//! due time claims a run, a row with no chat yet, and a claimed run is
//! started, its chat made in the transaction that marks it going
//! ([`start`]). So a chasmd that dies in between starts it once it is back.
//! Due times missed while the machine slept or chasmd was down make one
//! run, and one that passes while a run isn't released is counted on that
//! run and makes none.
//!
//! A run is over once nothing of its own will wake its agent ([`over`]).
//! What its agent last reported ([`Action::ReportAutomation`]) is then its
//! outcome, and its process is stopped. A later message in its chat changes
//! neither. What the user is to be told of a run is kept until the app told
//! it ([`notices`]). The next run may start once this one is over, or for a
//! run with a worktree of its own once nothing is left there that isn't
//! merged ([`tree`]). A deleted automation is hidden, and purged with its
//! runs' chats [`PURGE_AFTER_MS`] later ([`purge`]). Of one that stays, a
//! run's chat goes [`KEEP_CHAT_MS`] after its last message unless its
//! changes wait, and the run's row stays.

pub(crate) mod clock;
pub(crate) mod notices;
pub(crate) mod over;
pub(crate) mod prompt;
mod purge;
pub(crate) mod start;
mod store;
pub(crate) mod tree;

use std::path::Path;
use std::sync::Arc;

use chasm_model::{ActionId, AgentMode, Harness};
use chasm_protocol::{
    Action, AutomationChange, AutomationHold, AutomationId, AutomationPause, AutomationPlace,
    AutomationRow, AutomationRunId, Created, FetchBody, FetchError, NewAutomation, Preset,
    ProjectId, Rejection, Repeat,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub(crate) use purge::Purging;
pub(crate) use store::{cards, replied, replied_since, row, rows, run_of, stopped};

use crate::publish::global::GlobalMsg;
use crate::{Shared, now_ms};

/// How long after its deletion an automation can be brought back.
pub(crate) const PURGE_AFTER_MS: i64 = 60_000;

/// How long after its automation's deletion a run that goes on is stopped:
/// once the app offers no Undo any more, which it does for 8 seconds.
const STOP_AFTER_MS: i64 = 9_000;

/// How long after its last message a run's chat is kept.
pub(crate) const KEEP_CHAT_MS: i64 = 30 * 24 * 60 * 60_000;

/// Room kept beside an automation's own prompt for what chasm tells each
/// run with it.
const AROUND_PROMPT: usize = 32 * 1024;

fn bad(reason: impl Into<String>) -> Rejection {
    Rejection::BadAutomation {
        reason: reason.into(),
    }
}

fn internal(e: impl ToString) -> Rejection {
    Rejection::Internal {
        message: e.to_string(),
    }
}

/// Carries out an automation action. Each finds what it did already if it
/// is carried out again: an added automation and a started run have the
/// action's ID.
pub(crate) fn act(
    shared: &Arc<Shared>,
    action_id: ActionId,
    action: &Action,
) -> Result<Option<Created>, Rejection> {
    let created = match action {
        Action::AddAutomation { automation } => Some(add(shared, action_id, automation)?),
        Action::ChangeAutomation {
            automation,
            base,
            change,
        } => Some(change_one(shared, action_id, automation, *base, change)?),
        Action::PauseAutomation { automation, paused } => {
            pause(shared, automation, *paused)?;
            Some(saved(shared, automation)?)
        }
        Action::RunAutomation { automation } => Some(run_now(shared, action_id, automation)?),
        Action::DeleteAutomation { automation } => {
            delete(shared, automation)?;
            None
        }
        Action::UndoDeleteAutomation { automation } => {
            undo_delete(shared, automation)?;
            None
        }
        Action::MarkAutomationRunSeen { run } => {
            if !in_tx(shared, |tx| store::see(tx, run, now_ms()).map_err(internal))? {
                return Ok(None);
            }
            None
        }
        Action::MarkAutomationNoticesTold {
            automation,
            notices,
        } => {
            if in_tx(shared, |tx| {
                notices::told(tx, automation, notices, now_ms()).map_err(internal)
            })? {
                changed(shared);
            }
            return Ok(None);
        }
        Action::StopAutomationRun { run } => {
            over::stop(shared, run)?;
            None
        }
        Action::ReportAutomation {
            session,
            kind,
            text,
        } => {
            over::report(shared, *session, *kind, text)?;
            None
        }
        _ => unreachable!("routed by its kind"),
    };
    changed(shared);
    shared.wake_schedule();
    let shown_in = match action {
        Action::AddAutomation { .. } => Some(AutomationId(action_id.to_string())),
        Action::ChangeAutomation { automation, .. }
        | Action::DeleteAutomation { automation }
        | Action::UndoDeleteAutomation { automation } => Some(automation.clone()),
        _ => None,
    };
    if let Some(id) = shown_in {
        let chat = shared
            .with_db(|db| store::made_in(db, &id))
            .map_err(internal)?;
        if let Some(chat) = chat {
            shared.engine().control_changed(&chat);
        }
    }
    Ok(created)
}

/// What `f` comes to, in a transaction that is dropped if it fails.
fn in_tx<T>(
    shared: &Shared,
    f: impl FnOnce(&Connection) -> Result<T, Rejection>,
) -> Result<T, Rejection> {
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    let done = f(&tx)?;
    tx.commit().map_err(internal)?;
    Ok(done)
}

/// The folder of `project`, if chasm knows it.
fn root_of(shared: &Shared, project: &ProjectId) -> rusqlite::Result<Option<String>> {
    shared.with_db(|db| {
        db.query_row(
            "SELECT root FROM projects WHERE project_id = ?1",
            [&project.0],
            |r| r.get(0),
        )
        .optional()
    })
}

/// Has the index read the automations again.
pub(crate) fn changed(shared: &Shared) {
    shared.publish(GlobalMsg::Automations);
}

/// Answers `FetchReq::Automation`.
pub(crate) fn fetch(
    shared: &Shared,
    id: &AutomationId,
    before: Option<&AutomationRunId>,
    limit: u32,
) -> Result<FetchBody, FetchError> {
    store::detail(&shared.db(), id, before, limit)
        .map_err(|e| FetchError::Internal {
            message: e.to_string(),
        })?
        .map(|detail| FetchBody::Automation {
            automation: Box::new(detail),
        })
        .ok_or(FetchError::NotFound {})
}

/// `name` as saved.
fn checked_name(name: &str) -> Result<&str, Rejection> {
    let name = name.trim();
    if name.is_empty() {
        return Err(bad("give the automation a name"));
    }
    if name.contains(['\n', '\r']) {
        return Err(bad("the name must be one line"));
    }
    Ok(name)
}

/// `repeat` as saved, with its first time after `now`.
fn checked_repeat(repeat: &Repeat, now: i64) -> Result<(Repeat, i64), Rejection> {
    let repeat = match repeat {
        Repeat::Every { every_ms } if *every_ms < crate::schedule::MIN_EVERY_MS => {
            return Err(bad(
                "an automation can't run more than once a minute: make it 1m or longer",
            ));
        }
        Repeat::Every { .. } => repeat.clone(),
        Repeat::Cron { cron } => Repeat::Cron {
            cron: crate::schedule::normal_cron(cron).map_err(bad)?,
        },
    };
    let next = crate::schedule::next_slot(&repeat, now, now)
        .ok_or_else(|| bad("the schedule never falls due: make its interval shorter"))?;
    Ok((repeat, next))
}

/// What an automation's runs start with, every choice made.
struct Setup {
    mode: AgentMode,
    model: Option<String>,
    effort: Option<String>,
}

/// Checks that chats of `harness` can start in `project` with what is
/// chosen, and fills in the rest as a new chat there would have it.
fn set_up(
    shared: &Shared,
    project: &ProjectId,
    place: AutomationPlace,
    harness: Harness,
    (mode, model, effort): (Option<AgentMode>, Option<&str>, Option<&str>),
) -> Result<Setup, Rejection> {
    let root = root_of(shared, project).map_err(internal)?;
    let root = root.ok_or_else(|| bad("there is no such project"))?;
    if !Path::new(&root).is_dir() {
        return Err(bad(format!(
            "the project's folder {root} is gone: bring it back, or use another project"
        )));
    }
    if place == AutomationPlace::Worktree {
        crate::worktree::project_of(shared, project).map_err(bad)?;
    }
    let profile = crate::profile::of_project(shared, project).map_err(bad)?;
    crate::harness::startable(harness, &profile)?;
    if let Some(model) = model {
        harness.check_model(model).map_err(bad)?;
    }
    if let Some(effort) = effort {
        harness.check_effort(effort).map_err(bad)?;
    }
    if let Some(mode) = mode
        && !harness.modes().contains(&mode)
    {
        let has: Vec<_> = harness.modes().iter().map(|m| m.as_str()).collect();
        return Err(bad(format!(
            "{} has no {} mode: {}",
            harness.display_name(),
            mode.as_str(),
            match has.is_empty() {
                true => "leave the mode out".to_owned(),
                false => format!("use one of {}", has.join(", ")),
            }
        )));
    }
    let own = match crate::harness::start_defaults(shared, project, None, harness, model, true) {
        Ok(FetchBody::StartDefaults { defaults, .. }) => *defaults,
        Ok(_) => unreachable!("answers with the defaults"),
        Err(e) => return Err(internal(format!("{e:?}"))),
    };
    if model.is_some() || effort.is_some() {
        let listed = (shared.engine().slash()).models(harness, Path::new(&root), &profile);
        let default = own.model.as_ref().map(Preset::value);
        harness
            .check_listed(&listed, model, effort, default)
            .map_err(bad)?;
    }
    if own.auto_disabled && mode == Some(AgentMode::Auto) {
        return Err(bad(format!(
            "{}'s auto mode is turned off on this machine: use another mode",
            harness.display_name()
        )));
    }
    let set = |preset: Option<Preset>| match preset {
        Some(Preset::Set { value }) => Some(value),
        _ => None,
    };
    let mode = mode
        .or_else(|| crate::command::default_mode(shared, harness))
        .unwrap_or_else(|| {
            // One without modes, or that asks only if told to, never asks.
            if harness.modes().is_empty() || harness.caps().approvals_mode {
                AgentMode::Bypass
            } else {
                (own.mode.as_ref())
                    .and_then(|m| AgentMode::parse(m.value()))
                    .filter(|m| harness.modes().contains(m))
                    .unwrap_or(AgentMode::Default)
            }
        });
    Ok(Setup {
        mode,
        model: model
            .map(str::to_owned)
            .or_else(|| set(own.model).filter(|m| harness.check_model(m).is_ok())),
        effort: effort
            .map(str::to_owned)
            .or_else(|| set(own.effort).filter(|e| harness.check_effort(e).is_ok())),
    })
}

fn checked_prompt(
    shared: &Shared,
    project: &ProjectId,
    harness: Harness,
    prompt: &str,
) -> Result<(), Rejection> {
    if prompt.trim().is_empty() {
        return Err(bad("the prompt is empty"));
    }
    let profile = crate::profile::of_project(shared, project).map_err(bad)?;
    let padded = format!("{prompt}{}", " ".repeat(AROUND_PROMPT));
    if fits(shared, harness, &profile, &padded) {
        Ok(())
    } else {
        Err(bad(
            "the prompt is too long: put the long part in a file that each run can read, and name \
             it in the prompt",
        ))
    }
}

/// Whether `harness` takes `text` as one prompt.
fn fits(shared: &Shared, harness: Harness, profile: &crate::profile::Profile, text: &str) -> bool {
    let id = ActionId(ulid::Ulid::nil());
    crate::command::fits(shared, id, harness, profile, text).is_ok()
}

fn saved(shared: &Shared, id: &AutomationId) -> Result<Created, Rejection> {
    let row = row(&shared.db(), id)
        .map_err(internal)?
        .ok_or(Rejection::NotFound {})?;
    Ok(Created::Automation {
        automation: Box::new(row),
    })
}

/// `new` as it would be saved here, every choice made.
fn fit(shared: &Shared, new: &NewAutomation) -> Result<NewAutomation, Rejection> {
    let name = checked_name(&new.name)?;
    let (repeat, _) = checked_repeat(&new.repeat, now_ms())?;
    let chosen = (new.mode, new.model.as_deref(), new.effort.as_deref());
    let setup = set_up(shared, &new.project, new.place, new.harness, chosen)?;
    checked_prompt(shared, &new.project, new.harness, &new.prompt)?;
    Ok(NewAutomation {
        name: name.to_owned(),
        repeat,
        mode: Some(setup.mode),
        model: setup.model,
        effort: setup.effort,
        ..new.clone()
    })
}

fn add(shared: &Shared, action_id: ActionId, new: &NewAutomation) -> Result<Created, Rejection> {
    let id = AutomationId(action_id.to_string());
    let there = shared
        .with_db(|db| store::exists(db, &id))
        .map_err(internal)?;
    if there {
        return saved(shared, &id);
    }
    let new = &fit(shared, new)?;
    let now = now_ms();
    let (repeat, next) = checked_repeat(&new.repeat, now)?;
    in_tx(shared, |tx| {
        tx.execute(
            "INSERT INTO automations (automation_id, name, prompt, project_id, place, repeat, \
             anchor_ms, next_ms, harness, mode, model, effort, created_ms, rev, \
             paused) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?7, ?1, ?13)",
            params![
                id.0,
                new.name,
                new.prompt,
                new.project.0,
                store::place_text(new.place),
                store::json(&repeat),
                now,
                next,
                new.harness.as_str(),
                new.mode.unwrap_or(AgentMode::Default).as_str(),
                new.model,
                new.effort,
                (new.paused).then(|| store::json(&AutomationPause::User {})),
            ],
        )
        .map_err(internal)?;
        if let Some(session) = new.made_in {
            // One this machine doesn't have shows no card.
            tx.execute(
                "INSERT INTO automation_cards (automation_id, session_id, name, made_ms) \
             SELECT ?1, session_id, ?3, ?4 FROM sessions WHERE session_id = ?2",
                params![id.0, session.to_string(), new.name, now],
            )
            .map_err(internal)?;
        }
        Ok(())
    })?;
    saved(shared, &id)
}

/// Automation `id` with its prompt.
fn own(db: &Connection, id: &AutomationId) -> Result<(AutomationRow, String), Rejection> {
    store::definition(db, id)
        .map_err(internal)?
        .ok_or(Rejection::NotFound {})
}

/// Fails while a run of `id` goes on or its changes wait, which are in its
/// project.
fn check_free(db: &Connection, id: &AutomationId) -> Result<(), Rejection> {
    let what = "its project can't be changed while a run";
    match store::held_by(db, id).map_err(internal)? {
        None => Ok(()),
        Some((_, AutomationHold::Going {})) => Err(bad(format!("{what} is going"))),
        Some((_, AutomationHold::Changes { worktree, .. })) => Err(bad(format!(
            "{what}'s changes wait to be merged or removed, in {worktree}"
        ))),
    }
}

fn change_one(
    shared: &Shared,
    action_id: ActionId,
    id: &AutomationId,
    base: Option<ActionId>,
    change: &AutomationChange,
) -> Result<Created, Rejection> {
    while !try_change(shared, action_id, id, base, change)? {}
    saved(shared, id)
}

/// Makes `change`, checked against what is saved: whether that was still
/// the same when it came to saving.
fn try_change(
    shared: &Shared,
    action_id: ActionId,
    id: &AutomationId,
    base: Option<ActionId>,
    change: &AutomationChange,
) -> Result<bool, Rejection> {
    let now = now_ms();
    let (old, old_prompt) = own(&shared.db(), id)?;
    if old.rev == action_id {
        return Ok(true);
    }
    if base.is_some_and(|base| base != old.rev) {
        return Err(Rejection::AutomationChanged {});
    }
    let name = change.name.as_deref().map(checked_name).transpose()?;
    let repeat = (change.repeat.as_ref())
        .map(|r| checked_repeat(r, now))
        .transpose()?;
    let new = change.clone().applied(&old, &old_prompt);
    let (project, harness) = (&new.project, new.harness);
    let setup = if change.project.is_some()
        || change.place.is_some()
        || change.harness.is_some()
        || change.mode.is_some()
        || change.model.is_some()
        || change.effort.is_some()
    {
        let chosen = (new.mode, new.model.as_deref(), new.effort.as_deref());
        set_up(shared, project, new.place, harness, chosen)?
    } else {
        Setup {
            mode: old.mode,
            model: old.model.clone(),
            effort: old.effort.clone(),
        }
    };
    if change.prompt.is_some() || harness != old.harness {
        checked_prompt(shared, project, harness, &new.prompt)?;
    }
    in_tx(shared, |tx| {
        let same = (store::definition(tx, id).map_err(internal)?)
            .is_some_and(|(row, prompt)| row == old && prompt == old_prompt);
        if !same {
            return Ok(false);
        }
        let moves = *project != old.project;
        if moves {
            check_free(tx, id)?;
        }
        if let Some(name) = name {
            tx.execute(
                "UPDATE automation_cards SET name = ?2 WHERE automation_id = ?1",
                params![id.0, name],
            )
            .map_err(internal)?;
        }
        tx.execute(
            "UPDATE automations SET name = coalesce(?2, name), prompt = coalesce(?3, prompt), \
         project_id = ?4, harness = ?5, mode = ?6, model = ?7, effort = ?8, place = ?9, \
         rev = ?10 \
         WHERE automation_id = ?1",
            params![
                id.0,
                name,
                change.prompt,
                project.0,
                harness.as_str(),
                setup.mode.as_str(),
                setup.model,
                setup.effort,
                store::place_text(new.place),
                action_id.to_string(),
            ],
        )
        .map_err(internal)?;
        if let Some((repeat, next)) = &repeat {
            tx.execute(
                "UPDATE automations SET repeat = ?2, anchor_ms = ?3, next_ms = ?4 \
             WHERE automation_id = ?1",
                params![id.0, store::json(repeat), now, next],
            )
            .map_err(internal)?;
        }
        // In another project, the folder that was gone no longer matters.
        if moves && matches!(old.paused, Some(AutomationPause::FolderGone { .. })) {
            store::resume(tx, id, now).map_err(internal)?;
        }
        Ok(true)
    })
}

fn pause(shared: &Shared, id: &AutomationId, paused: bool) -> Result<(), Rejection> {
    in_tx(shared, |tx| {
        let (old, _) = own(tx, id)?;
        match (paused, &old.paused) {
            (true, None) => {
                store::pause(tx, id, &AutomationPause::User {}).map_err(internal)?;
            }
            (false, Some(why)) => {
                if let AutomationPause::FolderGone { path } = why
                    && !Path::new(path).is_dir()
                {
                    return Err(bad(format!(
                        "the project's folder {path} is still gone; bring it back, or change the \
                     automation's project"
                    )));
                }
                store::resume(tx, id, now_ms()).map_err(internal)?;
            }
            (true, Some(_)) | (false, None) => {}
        }
        Ok(())
    })
}

fn run_now(
    shared: &Arc<Shared>,
    action_id: ActionId,
    id: &AutomationId,
) -> Result<Created, Rejection> {
    tree::look_first(shared, id).map_err(internal)?;
    in_tx(shared, |tx| {
        own(tx, id)?;
        let run = AutomationRunId(action_id.to_string());
        let again: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM automation_runs WHERE run_id = ?1)",
                [&run.0],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if again {
            return Ok(Created::AutomationRun { run, held: None });
        }
        if let Some((open, hold)) = store::held_by(tx, id).map_err(internal)? {
            return Ok(Created::AutomationRun {
                run: open,
                held: Some(Box::new(hold)),
            });
        }
        store::claim(tx, &run, id, None, None, now_ms()).map_err(internal)?;
        Ok(Created::AutomationRun { run, held: None })
    })
}

fn delete(shared: &Shared, id: &AutomationId) -> Result<(), Rejection> {
    let db = shared.db();
    if !store::exists(&db, id).map_err(internal)? {
        return Err(Rejection::NotFound {});
    }
    db.execute(
        "UPDATE automations SET deleted_ms = ?2 WHERE automation_id = ?1 AND deleted_ms IS NULL",
        params![id.0, now_ms()],
    )
    .map_err(internal)?;
    Ok(())
}

fn undo_delete(shared: &Shared, id: &AutomationId) -> Result<(), Rejection> {
    let db = shared.db();
    if !store::exists(&db, id).map_err(internal)? {
        return Err(Rejection::Expired {});
    }
    // A purge begins only once this no longer finds it.
    db.execute(
        "UPDATE automations SET deleted_ms = NULL WHERE automation_id = ?1 \
         AND deleted_ms IS NOT NULL AND deleted_ms > ?2",
        params![id.0, now_ms() - PURGE_AFTER_MS],
    )
    .map_err(internal)?;
    let gone: bool = db
        .query_row(
            "SELECT deleted_ms IS NOT NULL FROM automations WHERE automation_id = ?1",
            [&id.0],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if gone {
        Err(Rejection::Expired {})
    } else {
        Ok(())
    }
}
