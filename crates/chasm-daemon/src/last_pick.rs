//! The model and effort the user last picked, which a new chat starts with.
//!
//! A pick is one the user makes in the app ([`Action::SetModel`] and
//! [`Action::SetEffort`] with `picked`), in any chat, running or not. What
//! the CLI, an agent or a preset chooses isn't one, nor a switch the agent
//! makes itself. Picks are kept per profile and harness, as each profile may
//! use another account, with other models.
//!
//! - Picking a model remembers it, with the chat's effort if that is the
//!   remembered one. Picking the model the harness starts with anyway
//!   remembers none, so new chats follow the harness's settings.
//! - Picking an effort remembers it with the chat's model, if that is the
//!   one new chats start with: on another model, such as one a coordinator
//!   gave its worker, it says nothing of new chats. Picking the model's
//!   default remembers none.
//!
//! A chat the user opens (`last_picked` in its action), or one whose harness
//! the user changes before its first run, is given the remembered choices as
//! its own ([`carry`]), so what its composer shows is what its agent starts
//! with. Ones the harness doesn't list there are left out ([`start`]), and
//! stay remembered. The list may change, or first arrive, after the chat was
//! made: until its first run the choices are checked again as it does, and as
//! that run starts ([`settle`]).
//!
//! [`Action::SetModel`]: chasm_protocol::Action::SetModel
//! [`Action::SetEffort`]: chasm_protocol::Action::SetEffort

use std::path::Path;

use chasm_model::{Harness, ModelOption, SessionId};
use chasm_protocol::{Preset, StartPick};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;
use crate::profile::Profile;

/// The `model_action` and `effort_action` of a choice [`carry`] made: one the
/// user makes in the chat names its action instead.
const CARRIED: &str = "last-picked";

/// What is remembered for a harness in a profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Pick {
    model: Option<String>,
    effort: Option<String>,
    /// The model `effort` was picked for.
    effort_of: Option<String>,
}

/// What is known of the models of `harness` in a directory and profile.
pub(crate) struct Known<'a> {
    pub harness: Harness,
    /// Empty while they aren't known.
    pub models: &'a [ModelOption],
    /// The one it starts with where nothing is chosen.
    pub default: Option<&'a str>,
}

impl Known<'_> {
    fn same(&self, a: &str, b: &str) -> bool {
        let id = |m| ModelOption::find(self.models, m).map(|m| &m.id);
        a == b || id(a).is_some_and(|a| Some(a) == id(b))
    }

    /// Whether `model` takes `effort`; while the models aren't known,
    /// whether the harness might.
    fn takes(&self, model: &str, effort: &str) -> bool {
        if self.models.is_empty() || !self.harness.caps().reported_models {
            return self.harness.check_effort(effort).is_ok();
        }
        ModelOption::find(self.models, model).is_some_and(|m| m.efforts.iter().any(|e| e == effort))
    }
}

fn read(db: &Connection, profile: &str, harness: Harness) -> rusqlite::Result<Option<Pick>> {
    db.query_row(
        "SELECT model, effort, effort_of FROM last_picks \
         WHERE profile_id = ?1 AND harness = ?2",
        params![profile, harness.as_str()],
        |r| {
            Ok(Pick {
                model: r.get(0)?,
                effort: r.get(1)?,
                effort_of: r.get(2)?,
            })
        },
    )
    .optional()
}

fn write(tx: &Connection, profile: &str, harness: Harness, pick: &Pick) -> rusqlite::Result<()> {
    if *pick == Pick::default() {
        return tx
            .execute(
                "DELETE FROM last_picks WHERE profile_id = ?1 AND harness = ?2",
                params![profile, harness.as_str()],
            )
            .map(drop);
    }
    tx.execute(
        "INSERT OR REPLACE INTO last_picks (profile_id, harness, model, effort, effort_of) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            profile,
            harness.as_str(),
            pick.model,
            pick.effort,
            pick.effort_of
        ],
    )
    .map(drop)
}

/// What a new chat starts with of `pick`: its model if listed, else nothing
/// of it, and its effort if it was picked for the model the chat starts on,
/// which takes it.
fn start(pick: &Pick, known: &Known<'_>) -> StartPick {
    let model = match &pick.model {
        Some(model) if !known.models.is_empty() => match ModelOption::find(known.models, model) {
            Some(listed) => Some(listed.id.clone()),
            None => return StartPick::default(),
        },
        model => model.clone(),
    };
    let on = model.as_deref().or(known.default);
    let effort = pick.effort.clone().filter(|effort| {
        on.is_some_and(|on| {
            (pick.effort_of.as_deref()).is_some_and(|of| known.same(on, of))
                && known.takes(on, effort)
        })
    });
    StartPick { model, effort }
}

/// What a new chat of `harness` in `profile` starts with, where it lists
/// `models` and starts on `default` by its settings, read only if needed.
pub(crate) fn start_in(
    db: &Connection,
    profile: &Profile,
    harness: Harness,
    models: impl FnOnce() -> Vec<ModelOption>,
    default: impl FnOnce(&[ModelOption]) -> Option<String>,
) -> StartPick {
    let pick = read(db, &profile.id, harness).unwrap_or_else(|e| {
        eprintln!("chasmd: cannot read the last picked model: {e}");
        None
    });
    let Some(pick) = pick else {
        return StartPick::default();
    };
    let models = models();
    let default = default(&models);
    start(
        &pick,
        &Known {
            harness,
            models: &models,
            default: default.as_deref(),
        },
    )
}

/// What a new chat of `harness` in `cwd`, canonical, in `profile` starts
/// with. Reads settings files.
pub(crate) fn starting(
    shared: &Shared,
    harness: Harness,
    cwd: &Path,
    profile: &Profile,
) -> StartPick {
    // Its own statement: nothing else is read under the lock.
    let any = read(&shared.db(), &profile.id, harness);
    if matches!(any, Ok(None)) {
        return StartPick::default();
    }
    let engine = shared.engine();
    let models = engine.slash().shown_models(harness, cwd, profile);
    let default = engine.default_model(harness, cwd, profile, &models);
    start_in(&shared.db(), profile, harness, || models, |_| default)
}

/// Gives `session`, which has no model or effort chosen, those of `pick`.
pub(crate) fn carry(tx: &Connection, session: SessionId, pick: &StartPick) -> rusqlite::Result<()> {
    if *pick == StartPick::default() {
        return Ok(());
    }
    tx.execute(
        "UPDATE sessions SET model = ?1, model_action = iif(?1 IS NULL, NULL, ?3), \
         effort = ?2, effort_action = iif(?2 IS NULL, NULL, ?3) WHERE session_id = ?4",
        params![pick.model, pick.effort, CARRIED, session.to_string()],
    )
    .map(drop)
}

/// A session that never ran, with a choice [`carry`] made.
pub(crate) struct Carried {
    pub harness: Harness,
    pub cwd: String,
    model: Option<String>,
    model_carried: bool,
    effort: Option<String>,
    effort_carried: bool,
}

pub(crate) fn carried(db: &Connection, session: &str) -> rusqlite::Result<Option<Carried>> {
    db.query_row(
        "SELECT harness, cwd, model, model_action IS ?2, effort, effort_action IS ?2 \
         FROM sessions WHERE session_id = ?1 AND current_run IS NULL \
           AND (model_action IS ?2 OR effort_action IS ?2)",
        params![session, CARRIED],
        |r| {
            Ok(Carried {
                harness: crate::harness::column(r, 0)?,
                cwd: r.get(1)?,
                model: r.get(2)?,
                model_carried: r.get(3)?,
                effort: r.get(4)?,
                effort_carried: r.get(5)?,
            })
        },
    )
    .optional()
}

/// Drops the carried choices of `session` that `known` doesn't list, an
/// effort with its model, unless the user chose since; whether it did.
pub(crate) fn settle(
    db: &Connection,
    session: &str,
    carried: &Carried,
    known: &Known<'_>,
) -> rusqlite::Result<bool> {
    if known.models.is_empty() {
        return Ok(false);
    }
    if carried.model_carried
        && let Some(model) = &carried.model
        && ModelOption::find(known.models, model).is_none()
    {
        let dropped = db.execute(
            "UPDATE sessions SET model = NULL, model_action = NULL, \
             effort = NULL, effort_action = NULL \
             WHERE session_id = ?1 AND current_run IS NULL AND model_action = ?2 AND model = ?3",
            params![session, CARRIED, model],
        )?;
        return Ok(dropped > 0);
    }
    let on = carried.model.as_deref().or(known.default);
    if carried.effort_carried
        && let Some(effort) = &carried.effort
        && !on.is_some_and(|on| known.takes(on, effort))
    {
        let dropped = db.execute(
            "UPDATE sessions SET effort = NULL, effort_action = NULL \
             WHERE session_id = ?1 AND current_run IS NULL AND effort_action = ?2 AND effort = ?3",
            params![session, CARRIED, effort],
        )?;
        return Ok(dropped > 0);
    }
    Ok(false)
}

/// What a pick in a session is judged by, read before it is decided.
pub(crate) struct Picking {
    profile: String,
    harness: Harness,
    models: Vec<ModelOption>,
    default: Option<String>,
    /// The model the agent says it runs.
    reported: Option<String>,
    /// The effort the session's model runs at where none is chosen.
    default_effort: Option<String>,
}

impl Picking {
    pub(crate) fn read(shared: &Shared, session: SessionId) -> Result<Option<Self>, String> {
        let id = session.to_string();
        let row = shared
            .db()
            .query_row(
                "SELECT harness, cwd, model FROM sessions WHERE session_id = ?1",
                [&id],
                |r| {
                    Ok((
                        crate::harness::column(r, 0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((harness, cwd, chosen)) = row else {
            return Ok(None);
        };
        let engine = shared.engine();
        // A profile no longer in the config starts no new chat.
        let Ok(profile) = engine.profile_of(&id) else {
            return Ok(None);
        };
        let cwd = Path::new(&cwd);
        let live = engine.live(&id)?;
        let models = match live.models.is_empty() {
            true => engine.slash().shown_models(harness, cwd, &profile),
            false => live.models,
        };
        let default = engine.default_model(harness, cwd, &profile, &models);
        let on = (chosen.as_deref())
            .or(live.model.as_deref())
            .or(default.as_deref());
        let default_effort = on.and_then(|on| {
            let read = engine
                .start_settings(harness, cwd, &profile, Some(on))
                .effort;
            let (_, asked) = engine.slash().start_model(harness, cwd, &profile, Some(on));
            crate::harness::defaults::start_effort(harness, read, asked)
                .map(|e| Preset::value(&e).to_owned())
        });
        Ok(Some(Self {
            profile: profile.id,
            harness,
            models,
            default,
            reported: live.model,
            default_effort,
        }))
    }

    fn known(&self) -> Known<'_> {
        Known {
            harness: self.harness,
            models: &self.models,
            default: self.default.as_deref(),
        }
    }

    /// The session's chosen effort, and the model its next turn runs on.
    fn current(
        &self,
        tx: &Connection,
        session: SessionId,
    ) -> rusqlite::Result<(Option<String>, Option<String>)> {
        let (effort, model) = tx.query_row(
            "SELECT effort, model FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?)),
        )?;
        let on = model
            .or_else(|| self.reported.clone())
            .or_else(|| self.default.clone());
        Ok((effort, on))
    }

    /// Remembers that the user picked `model` in `session`, which isn't
    /// written to it yet.
    pub(crate) fn model(
        &self,
        tx: &Connection,
        session: SessionId,
        model: &str,
    ) -> rusqlite::Result<()> {
        let (effort, on) = self.current(tx, session)?;
        let was = read(tx, &self.profile, self.harness)?.unwrap_or_default();
        let pick = picked_model(&was, &self.known(), model, effort, on.as_deref());
        write(tx, &self.profile, self.harness, &pick)
    }

    /// Remembers that the user picked `effort` in `session`.
    pub(crate) fn effort(
        &self,
        tx: &Connection,
        session: SessionId,
        effort: &str,
    ) -> rusqlite::Result<()> {
        let (_, on) = self.current(tx, session)?;
        let was = read(tx, &self.profile, self.harness)?.unwrap_or_default();
        let default = self.default_effort.as_deref() == Some(effort);
        match on.and_then(|on| picked_effort(&was, &self.known(), effort, &on, default)) {
            Some(pick) => write(tx, &self.profile, self.harness, &pick),
            None => Ok(()),
        }
    }
}

/// What is remembered after `was` once `model` is picked in a chat on the
/// model `on` with `effort` chosen.
fn picked_model(
    was: &Pick,
    known: &Known<'_>,
    model: &str,
    effort: Option<String>,
    on: Option<&str>,
) -> Pick {
    let own = |effort: &String| {
        was.effort.as_ref() == Some(effort)
            && (was.effort_of.as_deref().zip(on)).is_some_and(|(of, on)| known.same(of, on))
    };
    // OpenCode's efforts are each model's own: a switch drops the choice.
    let kept = known.harness != Harness::OpenCode || on.is_some_and(|on| known.same(on, model));
    let effort = effort.filter(|e| kept && own(e) && known.takes(model, e));
    Pick {
        model: (!known.default.is_some_and(|d| known.same(d, model))).then(|| model.to_owned()),
        effort_of: effort.is_some().then(|| model.to_owned()),
        effort,
    }
}

/// What is remembered after `was` once `effort`, its model's own if
/// `default`, is picked in a chat on the model `on`; `None` if that isn't the
/// model new chats start with.
fn picked_effort(
    was: &Pick,
    known: &Known<'_>,
    effort: &str,
    on: &str,
    default: bool,
) -> Option<Pick> {
    let starts = was.model.as_deref().or(known.default)?;
    known.same(starts, on).then(|| Pick {
        model: was.model.clone(),
        effort: (!default).then(|| effort.to_owned()),
        effort_of: (!default).then(|| on.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Vec<ModelOption> {
        let model = |id: &str, resolved: &str, efforts: &[&str]| ModelOption {
            id: id.into(),
            name: id.into(),
            resolved: Some(resolved.into()),
            efforts: efforts.iter().map(|e| (*e).into()).collect(),
            ..ModelOption::default()
        };
        vec![
            model("opus", "claude-opus-5-5", &["low", "high", "max"]),
            model("sonnet", "claude-sonnet-5-5", &["low", "high"]),
            model("haiku", "claude-haiku-5-5", &[]),
        ]
    }

    fn known<'a>(models: &'a [ModelOption], default: Option<&'a str>) -> Known<'a> {
        Known {
            harness: Harness::Claude,
            models,
            default,
        }
    }

    fn pick(model: Option<&str>, effort: Option<(&str, &str)>) -> Pick {
        Pick {
            model: model.map(Into::into),
            effort: effort.map(|(e, _)| e.into()),
            effort_of: effort.map(|(_, of)| of.into()),
        }
    }

    fn starts(model: Option<&str>, effort: Option<&str>) -> StartPick {
        StartPick {
            model: model.map(Into::into),
            effort: effort.map(Into::into),
        }
    }

    #[test]
    fn a_new_chat_starts_with_the_pick_as_far_as_it_is_listed() {
        let models = models();
        let known = known(&models, Some("claude-opus-5-5"));
        let sonnet = pick(Some("sonnet"), Some(("high", "sonnet")));
        assert_eq!(start(&sonnet, &known), starts(Some("sonnet"), Some("high")));
        // Gone, with its effort.
        let gone = pick(Some("fable"), Some(("high", "fable")));
        assert_eq!(start(&gone, &known), starts(None, None));
        // The model no longer takes the effort.
        let max = pick(Some("sonnet"), Some(("max", "sonnet")));
        assert_eq!(start(&max, &known), starts(Some("sonnet"), None));
        // An effort alone is for the default it was picked on.
        let effort = pick(None, Some(("low", "opus")));
        assert_eq!(start(&effort, &known), starts(None, Some("low")));
        let elsewhere = Known {
            default: Some("sonnet"),
            ..known
        };
        assert_eq!(start(&effort, &elsewhere), starts(None, None));
        // Until the models are known, all of it.
        let unknown = Known {
            models: &[],
            ..elsewhere
        };
        assert_eq!(start(&gone, &unknown), starts(Some("fable"), Some("high")));
    }

    #[test]
    fn picking_the_default_model_follows_the_settings_again() {
        let models = models();
        let known = known(&models, Some("claude-opus-5-5"));
        let sonnet = picked_model(&Pick::default(), &known, "sonnet", None, Some("opus"));
        assert_eq!(sonnet, pick(Some("sonnet"), None));
        let back = picked_model(&sonnet, &known, "opus", None, Some("sonnet"));
        assert_eq!(back, Pick::default());
    }

    #[test]
    fn a_picked_model_keeps_only_an_effort_the_user_picked() {
        let models = models();
        let known = known(&models, Some("opus"));
        let was = pick(None, Some(("high", "opus")));
        let to = |model, effort: &str| {
            picked_model(&was, &known, model, Some(effort.into()), Some("opus"))
        };
        let high = pick(Some("sonnet"), Some(("high", "sonnet")));
        assert_eq!(to("sonnet", "high"), high);
        // An effort a coordinator gave the chat isn't the user's.
        assert_eq!(to("sonnet", "low"), pick(Some("sonnet"), None));
        // The model takes none.
        assert_eq!(to("haiku", "high"), pick(Some("haiku"), None));
    }

    #[test]
    fn a_picked_effort_counts_on_the_model_new_chats_start_with() {
        let models = models();
        let known = known(&models, Some("opus"));
        let was = pick(Some("sonnet"), None);
        assert_eq!(
            picked_effort(&was, &known, "low", "claude-sonnet-5-5", false),
            Some(pick(Some("sonnet"), Some(("low", "claude-sonnet-5-5"))))
        );
        // A worker's model, or one its agent fell back to.
        assert_eq!(picked_effort(&was, &known, "low", "opus", false), None);
        // The model's default effort again.
        let was = pick(None, Some(("low", "opus")));
        assert_eq!(
            picked_effort(&was, &known, "high", "opus", true),
            Some(Pick::default())
        );
    }

    #[test]
    fn picks_are_kept_per_profile_and_harness() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("chasm.sqlite")).unwrap();
        let (a, b) = (pick(Some("opus"), None), pick(Some("sonnet"), None));
        write(&db, "work", Harness::Claude, &a).unwrap();
        write(&db, "home", Harness::Claude, &b).unwrap();
        assert_eq!(read(&db, "work", Harness::Claude).unwrap(), Some(a));
        assert_eq!(read(&db, "home", Harness::Claude).unwrap(), Some(b));
        assert_eq!(read(&db, "work", Harness::Codex).unwrap(), None);
        write(&db, "work", Harness::Claude, &Pick::default()).unwrap();
        assert_eq!(read(&db, "work", Harness::Claude).unwrap(), None);
    }

    #[test]
    fn a_carried_choice_the_list_lacks_goes_until_the_first_run() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("chasm.sqlite")).unwrap();
        let models = models();
        let known = known(&models, Some("opus"));
        let chat = |pick: StartPick| {
            let id = SessionId(ulid::Ulid::generate());
            crate::command::insert_session(&db, id, "default", "/", Harness::Claude, false, 0)
                .unwrap();
            carry(&db, id, &pick).unwrap();
            id.to_string()
        };
        let settled = |id: &str| {
            if let Some(carried) = carried(&db, id).unwrap() {
                settle(&db, id, &carried, &known).unwrap();
            }
            db.query_row(
                "SELECT model, effort FROM sessions WHERE session_id = ?1",
                [id],
                |r| {
                    Ok(StartPick {
                        model: r.get(0)?,
                        effort: r.get(1)?,
                    })
                },
            )
            .unwrap()
        };
        let good = starts(Some("sonnet"), Some("high"));
        assert_eq!(settled(&chat(good.clone())), good);
        let gone = starts(Some("fable"), Some("high"));
        assert_eq!(settled(&chat(gone.clone())), starts(None, None));
        let effort = starts(Some("sonnet"), Some("max"));
        assert_eq!(settled(&chat(effort)), starts(Some("sonnet"), None));
        // The user's own choice in the chat stands, as does a run's.
        for change in [
            "model_action = 'x', effort_action = 'x'",
            "current_run = '1'",
        ] {
            let id = chat(gone.clone());
            db.execute(
                &format!("UPDATE sessions SET {change} WHERE session_id = ?1"),
                [&id],
            )
            .unwrap();
            assert_eq!(settled(&id), gone);
        }
    }
}
