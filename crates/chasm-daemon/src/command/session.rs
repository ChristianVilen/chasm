//! Session lifecycle and settings actions.

use super::*;
use crate::review::marks;

pub(super) fn decide(
    env: Env<'_>,
    fx: &mut Effects,
    prepared: Prepared,
    action: &Action,
) -> rusqlite::Result<ActResult> {
    let Env {
        tx,
        action_id,
        live,
        now,
        config,
        ..
    } = env;
    let Prepared {
        owner,
        default_modes,
        start,
        kind,
        ..
    } = prepared;
    Ok(match action {
        Action::NewSession {
            harness,
            ask_approvals,
            ..
        } if *harness == Harness::OpenCode && *ask_approvals => rejected(Rejection::Unsupported {}),
        Action::NewSession {
            harness,
            model,
            effort,
            mode,
            ..
        } if model
            .as_ref()
            .is_some_and(|m| harness.check_model(m).is_err())
            || (effort.as_ref()).is_some_and(|e| harness.check_effort(e).is_err())
            || mode.is_some_and(|m| !harness.modes().contains(&m)) =>
        {
            rejected(Rejection::Unsupported {})
        }
        Action::NewSession {
            harness,
            resume,
            ask_approvals,
            parent,
            model,
            effort,
            mode,
            ..
        } => match kind.new_session() {
            // A chasm session runs it already: that one is the answer, and
            // no second session resumes the same conversation. A fork is a
            // conversation of its own.
            Ok((_, (fork_tip, _)))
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
            Ok((_, (fork_tip, _)))
                if fork_tip.is_some()
                    && let Some(native) = resume
                    && let Some(owner) = fork_owner(tx, *harness, native)?
                    && crate::rewind::stepping(tx, &owner.to_string())? =>
            {
                rejected(Rejection::WorktreeBusy {})
            }
            // A removal that ended since it was prepared took its
            // directory; one still running is fenced above.
            Ok(((_, cwd, _), (fork_tip, _))) if !Path::new(&cwd).is_dir() => {
                rejected(match fork_tip {
                    Some(_) => Rejection::CannotFork {
                        reason: format!("{cwd} is gone"),
                    },
                    None => Rejection::NotFound {},
                })
            }
            Ok(((session, cwd, profile), (fork_tip, earlier))) => {
                insert_session(tx, session, &profile, &cwd, *harness, *ask_approvals, now)?;
                set_parent(tx, session, *parent)?;
                if let Some(parent) = *parent
                    && crate::remote::recorded(tx, parent)?
                {
                    crate::remote::record_activity(
                        tx,
                        crate::remote::Activity::Started {
                            session,
                            parent,
                            worktree: Some(&cwd),
                            project: owner.as_ref().map(|o| &o.project),
                            at_ms: now,
                        },
                    )?;
                }
                start_mode(
                    tx,
                    session,
                    *harness,
                    // A mode chosen says by itself whether it asks.
                    *ask_approvals && mode.is_none(),
                    mode.or_else(|| default_modes.get(harness).copied()),
                )?;
                crate::last_pick::carry(tx, session, &start)?;
                start_choices(tx, session, model.as_deref(), effort.as_deref(), action_id)?;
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
                    if let Some(items) = &earlier {
                        crate::import::record(tx, session, *harness, items)?;
                        fx.earlier = Some((session, items.clone()));
                    }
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
        } => match kind.fork_session() {
            // A removal that ended since it was prepared took its
            // directory; one still running is fenced above.
            Ok(((_, cwd, _), _)) if !Path::new(&cwd).is_dir() => rejected(Rejection::CannotFork {
                reason: format!("{cwd} is gone"),
            }),
            // Putting files back for a rewind not recorded yet: what it
            // would copy is about to go.
            Ok(_) if crate::rewind::stepping(tx, &source.to_string())? => {
                rejected(Rejection::WorktreeBusy {})
            }
            Ok(((session, cwd, profile), fork)) => {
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
            Err(reason) => rejected(reason),
        },
        Action::StartSideChat {
            session: parent,
            question,
        } => match *kind.start_side_chat() {
            Ok((allocated, start)) => {
                let session = allocated.0;
                let shown = crate::side_chat::start(
                    tx,
                    *parent,
                    question.as_deref(),
                    allocated,
                    &start,
                    owner.as_ref(),
                    action_id,
                    now,
                )?;
                if shown.is_ok() && question.is_some() {
                    fx.side_chat = Some(session);
                }
                placed(shown)
            }
            Err(reason) => rejected(reason),
        },
        Action::ReopenSideChat { session } => {
            placed(crate::side_chat::reopen(tx, *session, owner.as_ref())?)
        }
        Action::HandOver {
            session: source,
            to,
        } => match kind.hand_over() {
            // A removal that ended since it was prepared took its
            // directory; one still running is fenced above.
            Ok(((_, cwd, _), _)) if !Path::new(&cwd).is_dir() => {
                rejected(Rejection::CannotHandOver {
                    reason: format!("{cwd} is gone"),
                })
            }
            // Its conversation changed, or is about to, since it was
            // copied.
            Ok((_, handover))
                if crate::handover::mark(tx, &source.to_string())? != handover.mark
                    || crate::handover::prompting(tx, &source.to_string())? =>
            {
                rejected(Rejection::Busy {
                    reason: BusyReason::Prompt {},
                    agent: None,
                })
            }
            Ok(((session, cwd, profile), handover)) => {
                insert_session(
                    tx,
                    session,
                    &profile,
                    &cwd,
                    *to,
                    *to != Harness::OpenCode && handover.ask_approvals,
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
            Err(reason) => rejected(reason),
        },
        Action::Archive { session, force } => archive(env, fx, *session, *force)?,
        Action::StopAgent {
            session,
            expected_run,
        } => stop_agent(env, fx, (*session, *expected_run), kind.stop_agent_seen())?,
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
        Action::Rewind { session, .. } => match kind.rewind() {
            Ok(prepared) => rewind(env, fx, *session, prepared)?,
            Err(reason) => rejected(reason),
        },
        Action::UndoRewind { session, rewind } => {
            let put_back = match kind.undo_rewind() {
                Ok(put_back) => put_back,
                Err(reason) => return Ok(rejected(reason)),
            };
            match crate::rewind::undo(env.steps, tx, &session.to_string(), *rewind, put_back)? {
                Ok(undone) => {
                    fx.undone = Some(undone);
                    done()
                }
                Err(reason) => rejected(reason),
            }
        }
        Action::UndoArchive { session, archive } => {
            let session = session.to_string();
            if !has_receipt(tx, *archive)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            // A later archive's stop doesn't make a stale undo wait.
            if !disposition::archived_by(tx, &session, *archive)? {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            restore(env, fx, &session)?
        }
        Action::Restore { session } => {
            let session = session.to_string();
            if crate::automation::over::chat_deleted(tx, &session)? {
                return Ok(rejected(crate::automation::over::deleted_chat()));
            }
            if !disposition::is_archived(tx, &session)? {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            restore(env, fx, &session)?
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
                    BusyReason::AlreadyRan {}
                } else {
                    BusyReason::Prompt {}
                };
                return Ok(rejected(Rejection::Busy {
                    reason,
                    agent: None,
                }));
            }
            if crate::disposition::is_archived(tx, &id)? {
                return Ok(rejected(Rejection::Archived {}));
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
            let started = crate::profile::of_session(tx, config, &id)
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
                 mode_action = NULL, effort = NULL, effort_action = NULL, ask_approvals = 0, \
                 speed = NULL, speed_action = NULL, confirmed_speeds = '[]' \
                 WHERE session_id = ?2 AND harness != ?1",
                params![harness.as_str(), id],
            )?;
            tx.execute(
                "UPDATE sessions SET harness = ?1 WHERE session_id = ?2",
                params![harness.as_str(), id],
            )?;
            if was != *harness {
                if let Some(&mode) = default_modes.get(harness) {
                    put_in_mode(tx, &id, *harness, mode, action_id)?;
                }
                crate::last_pick::carry(tx, *session, &start)?;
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
            fx.poke = true;
            done()
        }
        // The scheduler gives the choice to the session's run between
        // turns ([`crate::scheduler`]).
        Action::SetModel { session, model, .. } => {
            let id = session.to_string();
            let Some((_, current_run)) = session_row(tx, &id)? else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let harness = crate::harness::session_harness(tx, &id)?;
            // Before its agent lists them, a model of the form it takes:
            // the choice is checked against the list the app offers it
            // from, and the agent when it runs.
            let offered = match live.models.is_empty() {
                false => live.models.iter().any(|m| m.id == *model),
                true => harness.check_model(model).is_ok(),
            };
            if !offered {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            if let Prep::Pick(Some(picking)) = &kind {
                picking.model(tx, *session, model)?;
            }
            let changed = tx.execute(
                "UPDATE sessions SET model = ?1, model_action = ?2 \
                 WHERE session_id = ?3 AND model IS NOT ?1",
                params![model, action_id.to_string(), id],
            )?;
            // OpenCode can refuse a switch and keep the previous model.
            // Only a deliberate retry after the reply gets a fresh intent.
            if changed == 0
                && harness == Harness::OpenCode
                && live.model.as_deref() != Some(model)
                && let RunState::Running { run } = live.run
                && let Some(current) = current_run
                && crate::source::parse_run(&current) == Some(run)
                && !crate::scheduler::choice_unanswered(tx, &id, &current, live)?
            {
                let intent = IntentId::setting_sql("model", "?2", "?3", "model_action");
                fx.poke = tx.execute(
                    &format!(
                        "UPDATE sessions SET model_action = ?1 WHERE session_id = ?2 \
                        AND EXISTS (SELECT 1 FROM outbox o WHERE o.intent_id = {intent})"
                    ),
                    params![action_id.to_string(), id, current],
                )? > 0;
                return Ok(done());
            }
            if changed > 0 && harness == Harness::OpenCode && live.model.as_deref() != Some(model) {
                // A different model has its own variants. Do not replay a
                // previous model's effort when this session resumes.
                tx.execute(
                    "UPDATE sessions SET effort=NULL, effort_action=NULL WHERE session_id=?1",
                    [&id],
                )?;
            }
            if changed > 0 {
                let models = match &kind {
                    Prep::Pick(Some(picking)) if live.models.is_empty() => picking.models(),
                    _ => &live.models,
                };
                crate::scheduler::drop_refused_effort(tx, &id, models, None)?;
            }
            if changed > 0 && matches!(harness, Harness::Claude | Harness::Codex) {
                let choice = speed_selection(tx, &id)?;
                if let Some(tier) = choice.tier
                    && tier != chasm_model::STANDARD
                    && !live
                        .model_option(model)
                        .is_some_and(|m| m.supports_speed(&tier))
                {
                    tx.execute(
                        "UPDATE sessions SET speed = ?1, speed_action = ?2 WHERE session_id = ?3",
                        params![chasm_model::STANDARD, action_id.to_string(), id],
                    )?;
                }
            }
            fx.poke = changed > 0;
            done()
        }
        Action::SetSpeed {
            session,
            tier,
            confirmed,
        } => {
            let id = session.to_string();
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            let harness = crate::harness::session_harness(tx, &id)?;
            if !matches!(harness, Harness::Claude | Harness::Codex) {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            let mut choice = speed_selection(tx, &id)?;
            if tier != chasm_model::STANDARD {
                let model: Option<String> = tx.query_row(
                    "SELECT model FROM sessions WHERE session_id = ?1",
                    [&id],
                    |r| r.get(0),
                )?;
                let next = chasm_model::ModelOption::speed_model(
                    &live.models,
                    model.as_deref().or(live.model.as_deref()),
                );
                if !next.is_some_and(|m| m.supports_speed(tier))
                    || live
                        .speed
                        .as_ref()
                        .and_then(chasm_model::SpeedReport::blocked)
                        .is_some()
                {
                    return Ok(rejected(Rejection::Unsupported {}));
                }
                if !choice.confirmed.contains(tier) {
                    if !confirmed {
                        return Ok(rejected(Rejection::Unsupported {}));
                    }
                    choice.confirmed.push(tier.clone());
                }
            }
            tx.execute("UPDATE sessions SET speed = ?1, speed_action = ?2, confirmed_speeds = ?3 WHERE session_id = ?4",
                params![tier, action_id.to_string(), serde_json::json!(choice.confirmed).to_string(), id])?;
            fx.poke = true;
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
        Action::SetEffort {
            session, effort, ..
        } => {
            let id = session.to_string();
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            let harness = crate::harness::session_harness(tx, &id)?;
            // An agent that lists its models takes an effort the model its
            // next turn runs on offers: the one chosen, else its own. Until
            // it lists them, one of the efforts its harness knows.
            let offered = if harness.caps().reported_models && !live.models.is_empty() {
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
            } else if harness.caps().reported_models {
                harness.check_effort(effort).is_ok()
            } else {
                harness.efforts().contains(&effort.as_str())
            };
            if !offered {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            if let Prep::Pick(Some(picking)) = &kind {
                picking.effort(tx, *session, effort)?;
            }
            // Chosen again, it is given again, as a mode is.
            tx.execute(
                "UPDATE sessions SET effort = ?1, effort_action = ?2 WHERE session_id = ?3",
                params![effort, action_id.to_string(), id],
            )?;
            fx.poke = true;
            done()
        }
        _ => unreachable!("routed to its own domain"),
    })
}

/// Whether nothing `session` does could race a stop of its run: no
/// request is open, no turn runs and no prompt is queued or on its way,
/// and its worktree's setup doesn't hold it. Returns its current run and
/// whether that is running.
pub(super) fn quiet(
    env: Env<'_>,
    session: &str,
) -> rusqlite::Result<Result<(Option<String>, bool), Rejection>> {
    let found = quiet_but_queued(env, session)?;
    if found.is_ok() {
        let queued: bool = env.tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 AND status = 'queued')",
            [session],
            |r| r.get(0),
        )?;
        if queued {
            return Ok(Err(Rejection::Busy {
                reason: BusyReason::Prompt {},
                agent: None,
            }));
        }
    }
    Ok(found)
}

/// As [`quiet`], except that prompts still queued, which no agent has
/// been given yet, don't count.
fn quiet_but_queued(
    env: Env<'_>,
    session: &str,
) -> rusqlite::Result<Result<(Option<String>, bool), Rejection>> {
    let Env {
        tx,
        st,
        live,
        resuming,
        ..
    } = env;
    let busy = |reason| {
        Ok(Err(Rejection::Busy {
            reason,
            agent: None,
        }))
    };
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
        if on_its_way || crate::scheduler::in_flight(tx, session, run, live.last_turn)? {
            return busy(BusyReason::Prompt {});
        }
    } else if resuming {
        // Its next run is being started.
        return Ok(Err(Rejection::RunUnavailable {}));
    }
    // Its worktree's setup holds it; the setup's checklist ends that.
    if crate::worktree::sets_up(tx, session)? {
        return Ok(Err(Rejection::WorktreeBusy {}));
    }
    let running = running.is_some();
    Ok(Ok((current, running)))
}

/// Stops the process of `id`'s current run, if nothing could need it:
/// besides what [`quiet`] checks, a background task it started.
pub(super) fn stop_agent(
    env: Env<'_>,
    fx: &mut Effects,
    (id, expected): (SessionId, Option<chasm_model::RunSeq>),
    seen: Option<StopAgentSeen>,
) -> rusqlite::Result<ActResult> {
    let Env { tx, live, now, .. } = env;
    let session = id.to_string();
    if disposition::is_archived(tx, &session)? {
        return Ok(rejected(Rejection::Archived {}));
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
    let (current, running) = match quiet(env, &session)? {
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
    let busy = |reason| {
        Ok(rejected(Rejection::Busy {
            reason,
            agent: None,
        }))
    };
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
        .is_some_and(|ep| ep.active_at(now));
    if limited || (seen.is_some_and(|s| s.continuing) && crate::auto_continue::soon(live, now)) {
        return busy(BusyReason::Turn {});
    }
    // No stop is recorded for the run, so the request is either accepted or
    // finds the run already ended.
    match stop::request(tx, &session, &run, now) {
        Ok(stop::Requested::Accepted) => fx.stops.push((session, run)),
        Ok(stop::Requested::Again { .. } | stop::Requested::Ended) => {
            return Ok(rejected(Rejection::AlreadyResolved {}));
        }
        Err(e) => return Ok(internal(e)),
    }
    Ok(done())
}

/// Rewinds `id` as `prepared` says, if nothing it does could race the
/// stop of its run, which the rewind ends.
pub(super) fn rewind(
    env: Env<'_>,
    fx: &mut Effects,
    id: SessionId,
    prepared: crate::rewind::Prepared,
) -> rusqlite::Result<ActResult> {
    let Env {
        tx,
        action_id,
        now,
        worktree_ops,
        steps,
        ..
    } = env;
    let session = id.to_string();
    if disposition::is_archived(tx, &session)? {
        return Ok(rejected(Rejection::Archived {}));
    }
    if stop::pending(tx, &session)?.is_some() {
        return Ok(rejected(Rejection::StopPending {}));
    }
    let (current, running) = match quiet(env, &session)? {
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
            crate::rewind::OnFiles {
                files: &chasm_model::RewoundFiles::Kept {},
                top: None,
                undo_ref: None,
            },
            now,
        )?,
        // Nothing else changes the files there meanwhile.
        Some(files)
            if crate::removal::fenced(tx, &files.top)?
                || crate::worktree::running_in(worktree_ops, tx, &files.top)? =>
        {
            return Ok(rejected(Rejection::WorktreeBusy {}));
        }
        Some(files) => crate::rewind::begin(steps, tx, action_id, &session, plan, files, now)?,
    }
    if running {
        match stop::request(tx, &session, &current, now) {
            Ok(stop::Requested::Accepted | stop::Requested::Again { completed: false }) => {
                fx.stops.push((session.clone(), current.clone()));
            }
            Ok(stop::Requested::Again { completed: true } | stop::Requested::Ended) => {}
            Err(e) => return Ok(internal(e)),
        }
    }
    fx.rewound = Some((action_id, prepared.files.is_some()));
    Ok(done())
}

/// Where `session` stands for an archive that takes it whatever it does:
/// its current run and whether that is running.
fn forced(
    env: Env<'_>,
    session: &str,
) -> rusqlite::Result<Result<(Option<String>, bool), Rejection>> {
    let Env { tx, .. } = env;
    // Its worktree's setup holds it; the setup's checklist ends that.
    if crate::worktree::sets_up(tx, session)? {
        return Ok(Err(Rejection::WorktreeBusy {}));
    }
    let current = session_row(tx, session)?.and_then(|(_, run)| run);
    let running = match &current {
        Some(run) => seal::ended(tx, session, run)?.is_none(),
        None => false,
    };
    Ok(Ok((current, running)))
}

/// Sets `session`'s queued prompts aside as stashed drafts, so that none
/// is sent. chasm's prompt about watch findings is dropped instead: its
/// text says nothing without the findings it carries. Review threads in one
/// go to the panel.
pub(crate) fn stash_queued(tx: &Connection, session: &str, now: i64) -> rusqlite::Result<()> {
    let queued: Vec<(String, String, String)> = tx
        .prepare(
            "SELECT action_id, text, attachments FROM prompts \
             WHERE session_id = ?1 AND status = 'queued' AND source IS NOT ?2 ORDER BY seq",
        )?
        .query_map(params![session, crate::watches::wake::source()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (action, text, attachments) in queued {
        let part = marks::users_part(tx, &action, &text)?;
        let empty = |part: &String| part.trim().is_empty() && attachments == "[]";
        if part.as_ref().is_some_and(empty) {
            continue;
        }
        tx.execute(
            "INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![action, session, part.unwrap_or(text), attachments, now],
        )?;
    }
    tx.execute(
        "DELETE FROM prompts WHERE session_id = ?1 AND status = 'queued'",
        [session],
    )
    .map(drop)
}

/// Archives `session`, if nothing it does could race its stop: no request
/// is open, no turn runs and no prompt is on its way to its agent. Its
/// queued prompts are kept as stashed drafts, which a restore shows
/// again. With `force` it archives it whatever it does.
pub(super) fn archive(
    env: Env<'_>,
    fx: &mut Effects,
    id: SessionId,
    force: bool,
) -> rusqlite::Result<ActResult> {
    let Env {
        tx, action_id, now, ..
    } = env;
    let session = id.to_string();
    if disposition::is_archived(tx, &session)? {
        return Ok(rejected(Rejection::Archived {}));
    }
    // Its side chats go with it: with only unused ones, it is unused too.
    fx.discarded
        .extend(crate::side_chat::discard_unused(tx, id)?);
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
    let found = match force {
        true => forced(env, &session)?,
        false => quiet_but_queued(env, &session)?,
    };
    let (current, running) = match found {
        Ok(found) => found,
        Err(reason) => return Ok(rejected(reason)),
    };
    stash_queued(tx, &session, now)?;
    fx.withdrawn
        .extend(crate::worktree::withdraw(tx, &session)?);
    let running = running.then_some(current.as_deref()).flatten();
    let mut stopped = disposition::archive(tx, &session, action_id, now)?;
    fx.schedule = true;
    crate::layout::unbind_agent(tx, id)?;
    // Its side chats go with it, busy or not.
    let sides = crate::side_chat::archive_with(tx, id, action_id, now)?;
    stopped += sides.stopped;
    fx.dispositions.extend(sides.archived);
    fx.stops.extend(sides.stops);
    fx.discarded.extend(sides.discarded);
    if let Some(run) = running {
        match stop::request(tx, &session, run, now) {
            Ok(stop::Requested::Accepted | stop::Requested::Again { completed: false }) => {
                fx.stops.push((session, run.to_owned()));
            }
            Ok(stop::Requested::Again { completed: true } | stop::Requested::Ended) => {}
            Err(e) => return Ok(internal(e)),
        }
    } else if let Some(run) = &current {
        // Its run ended for a restart that an archived session doesn't
        // take, and that a later restore mustn't either.
        stop::take_restart(tx, &session, run)?;
    }
    Ok(ActResult::Done {
        created: (!stopped.is_empty()).then_some(Created::Archived { stopped }),
        draft_rev: None,
    })
}

/// Restores archived `session`, and the side chats archived with it, once
/// their stops have completed, with what the archive ended.
pub(super) fn restore(
    env: Env<'_>,
    fx: &mut Effects,
    session: &str,
) -> rusqlite::Result<ActResult> {
    let Env { tx, now, .. } = env;
    let sides = crate::side_chat::archived_with(tx, session)?;
    for s in sides.iter().map(String::as_str).chain([session]) {
        if stop::pending(tx, s)?.is_some() {
            return Ok(rejected(Rejection::StopPending {}));
        }
    }
    let mut waking = disposition::restore(tx, session, now)?.unwrap_or(0);
    for side in sides {
        waking += disposition::restore(tx, &side, now)?.unwrap_or(0);
        fx.dispositions.extend(side.parse::<SessionId>().ok());
    }
    fx.schedule = true;
    Ok(ActResult::Done {
        created: (waking > 0).then_some(Created::Restored { waking }),
        draft_rev: None,
    })
}

/// The result of showing the side chat `shown` names where it says.
fn placed(shown: Result<crate::side_chat::Shown, Rejection>) -> ActResult {
    match shown {
        Ok((session, (window, pane))) => ActResult::Done {
            created: Some(Created::Placed {
                row: None,
                window,
                pane,
                resource: Placed::Agent { session },
            }),
            draft_rev: None,
        },
        Err(reason) => rejected(reason),
    }
}
