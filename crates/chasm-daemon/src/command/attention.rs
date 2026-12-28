//! Actions on what needs the user: seen marks, requests, interrupts, snoozes.

use super::*;
use chasm_model::{GoalChange, GoalStatus};

pub(super) fn decide(
    env: Env<'_>,
    fx: &mut Effects,
    prepared: Prepared,
    action: &Action,
) -> rusqlite::Result<ActResult> {
    let Env {
        tx,
        st,
        action_id,
        live,
        now,
        ..
    } = env;
    Ok(match action {
        Action::MarkSeen { session, turn } => {
            // Unnamed, the latest ended turn: never one still running, whose
            // finish the user hasn't seen.
            // A turn a refused steer superseded may be the one that ended,
            // before the steer's own turn.
            let latest = live.last_turn_end.as_ref().and(live.last_turn);
            let Some(turn) = turn.or(latest) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            if turn.run.0 == 0 || turn.n == 0 || live.last_turn.is_none_or(|last| turn > last) {
                return Ok(rejected(Rejection::NotFound {}));
            }
            tx.execute(
                "INSERT INTO seen_marks (session_id, run, turn) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (session_id) DO UPDATE SET run = excluded.run, turn = excluded.turn \
                 WHERE (excluded.run, excluded.turn) > (seen_marks.run, seen_marks.turn)",
                params![session.to_string(), turn.run.0, turn.n],
            )?;
            done()
        }
        Action::MarkUnread { session } => {
            if !crate::publish::completed(live) {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            if let Some(end) = &live.last_turn_end {
                let unread = crate::finish::Finish::Unread;
                crate::finish::set(tx, &session.to_string(), end.turn, unread)?;
            }
            // With no seen mark, the latest turn is unseen.
            tx.execute(
                "DELETE FROM seen_marks WHERE session_id = ?1",
                [session.to_string()],
            )?;
            done()
        }
        Action::Approve {
            session, request, ..
        }
        | Action::ApproveAlways {
            session, request, ..
        }
        | Action::Deny {
            session, request, ..
        }
        | Action::Answer {
            session, request, ..
        } => answer(env, fx, action, &session.to_string(), request)?,
        Action::Interrupt { session, turn } => {
            let session = session.to_string();
            let TurnState::Running { turn: t, cause, .. } = &live.turn else {
                return Ok(rejected(Rejection::NotCurrentTurn {}));
            };
            if t != turn {
                return Ok(rejected(Rejection::NotCurrentTurn {}));
            }
            let run = match writable(tx, st, &session, turn.run)? {
                Writable::Yes(run) => run,
                Writable::Gone => return Ok(rejected(Rejection::NotCurrentTurn {})),
                Writable::NotNow => return Ok(rejected(Rejection::RunUnavailable {})),
            };
            // An agent whose folder went may never answer.
            if crate::automation::tree::lost(tx, &session)? {
                return Ok(stop_run(tx, fx, session, run, env.now));
            }
            // One per action: interrupting again after one that went
            // nowhere writes again.
            let intent = format!("interrupt:{session}:{run}:{}:{action_id}", turn.n);
            let driver = driver_of(tx, &session)?;
            let Some(payload) = interrupt_payload(driver, &intent, *turn, cause, live) else {
                return Ok(rejected(Rejection::RunUnavailable {}));
            };
            write(tx, &intent, &session, &run, &payload, action_id, fx)?
        }
        Action::StopPrompt { session, prompt } => {
            let session = session.to_string();
            let row: Option<(String, Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT p.status, p.wait_turn, o.status FROM prompts p \
                     LEFT JOIN outbox o ON o.intent_id = p.intent_id \
                     WHERE p.session_id = ?1 AND p.action_id = ?2",
                    [&session, &prompt.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((status, wait_turn, written)) = row else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            if status == "queued" {
                // It never reaches the agent: the user has it back.
                let Ok((text, attachments)) = super::composer::queued_text(tx, &session, *prompt)?
                else {
                    return Ok(rejected(Rejection::NotFound {}));
                };
                let part = crate::review::marks::users_part(tx, &prompt.to_string(), &text)?;
                super::composer::unqueue(tx, &session, *prompt)?;
                let rev = draft_prepend(tx, &session, &part.unwrap_or(text), &attachments)?;
                // The rest of the queue may go now.
                fx.poke = true;
                return Ok(ActResult::Done {
                    created: None,
                    draft_rev: Some(rev),
                });
            }
            // Written, or on its way: until a turn starts after the one it
            // waits behind, the turn it starts is still to come.
            let waiting = matches!(live.turn, TurnState::Idle {})
                && wait_turn.as_deref() == Some(turn_key(live.last_turn).as_str())
                && matches!(written.as_deref(), Some("pending" | "written"));
            if !waiting {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            if crate::automation::tree::lost(tx, &session)?
                && let Some(run) = crate::session_row::current_run(tx, &session)?
            {
                return Ok(stop_run(tx, fx, session, run, env.now));
            }
            tx.execute(
                "UPDATE prompts SET stop_action = ?1 WHERE session_id = ?2 AND action_id = ?3",
                params![action_id.to_string(), session, prompt.to_string()],
            )?;
            // Its turn may have started meanwhile.
            fx.poke = true;
            done()
        }
        Action::SetGoal { session, change } => {
            let session = session.to_string();
            let harness = crate::harness::session_harness(tx, &session)?;
            if !harness.caps().goals {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            // Only a goal there is can be paused, resumed or cleared.
            if !matches!(change, GoalChange::Set { .. }) && live.goal.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            let RunState::Running { run } = live.run else {
                let GoalChange::Set { objective } = change else {
                    return Ok(rejected(Rejection::RunUnavailable {}));
                };
                if let Some(reason) = fenced(tx, &session)? {
                    return Ok(rejected(reason));
                }
                if unsupported(live) {
                    return Ok(rejected(Rejection::UnsupportedRequest {}));
                }
                if let Err(reason) = startable_now(tx, env.config, &session)? {
                    return Ok(rejected(reason));
                }
                if let Err(reason) = composer::begin_side_chat(tx, fx, &session, prepared.begins)? {
                    return Ok(rejected(reason));
                }
                queue_goal(tx, now, action_id, &session, &format!("/goal {objective}"))?;
                fx.poke = true;
                return Ok(done());
            };
            let run_id = match writable(tx, st, &session, run)? {
                Writable::Yes(run) => run,
                Writable::Gone | Writable::NotNow => {
                    return Ok(rejected(Rejection::RunUnavailable {}));
                }
            };
            let driver = crate::harness::driver(harness);
            let intent = format!("goal:{session}:{run_id}:{action_id}");
            let replacing = live.goal.is_some();
            let Some(payload) = driver.goal(&intent, change, replacing, live.ready_session(run))
            else {
                return Ok(rejected(Rejection::RunUnavailable {}));
            };
            write(tx, &intent, &session, &run_id, &payload, action_id, fx)?
        }
        Action::StopTask { session, run, task } => {
            if unsupported(live) {
                return Ok(rejected(Rejection::UnsupportedRequest {}));
            }
            let session = session.to_string();
            let running = matches!(live.run, RunState::Running { run: r } if r == *run)
                && live
                    .tasks
                    .iter()
                    .any(|t| t.id == *task && t.status == TaskStatus::Running);
            if !running {
                return Ok(rejected(Rejection::TaskNotRunning {}));
            }
            let run = match writable(tx, st, &session, *run)? {
                Writable::Yes(run) => run,
                Writable::Gone => return Ok(rejected(Rejection::TaskNotRunning {})),
                Writable::NotNow => return Ok(rejected(Rejection::RunUnavailable {})),
            };
            let driver = driver_of(tx, &session)?;
            let intent = format!("stop_task:{session}:{run}:{}:{action_id}", task.0);
            let Some(payload) = driver.stop_task(&intent, task) else {
                return Ok(rejected(Rejection::Unsupported {}));
            };
            write(tx, &intent, &session, &run, &payload, action_id, fx)?
        }
        Action::Snooze { session, until } => {
            if disposition::is_archived(tx, &session.to_string())? {
                return Ok(rejected(Rejection::Archived {}));
            }
            if matches!(until, SnoozeUntil::Deadline { at_ms } if *at_ms <= now) {
                return Ok(rejected(Rejection::Expired {}));
            }
            // The urgent causes open now don't wake it.
            let baseline = SessionFacts::from_live(session, live, now).snooze_baseline(now);
            let session = session.to_string();
            disposition::snooze(tx, &session, *until, &baseline, action_id, now)?;
            done()
        }
        Action::Wake { session } => {
            disposition::wake(tx, &session.to_string())?;
            done()
        }
        Action::UndoSnooze { session, snooze } => {
            if !has_receipt(tx, *snooze)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            if !disposition::undo(tx, &session.to_string(), *snooze, now)? {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            done()
        }
        _ => unreachable!("routed to its own domain"),
    })
}

/// Approve, Deny or Answer `request`.
pub(super) fn answer(
    env: Env<'_>,
    fx: &mut Effects,
    action: &Action,
    session: &str,
    request: &RequestId,
) -> rusqlite::Result<ActResult> {
    let Env {
        tx,
        st,
        action_id,
        live,
        ..
    } = env;
    let intent = IntentId::approve(session, &request.run.to_string(), &request.provider);
    let Some(open) = live.open_requests.iter().find(|r| r.id == *request) else {
        let latest = match live.run {
            RunState::Running { run } => Some((run, true)),
            RunState::Ended { run, .. } => Some((run, false)),
            RunState::NotStarted {} => None,
        };
        return Ok(rejected(match latest {
            Some((run, _)) if request.run < run => Rejection::Expired {},
            Some((run, false)) if request.run == run => Rejection::Expired {},
            Some((run, true)) if request.run == run && outbox::get(tx, &intent)?.is_some() => {
                Rejection::AlreadyResolved {}
            }
            _ => Rejection::NotFound {},
        }));
    };
    let driver = driver_of(tx, session)?;
    let reply = match (action, &open.req) {
        (_, Request::Interactive {}) => return Ok(rejected(Rejection::UnsupportedRequest {})),
        (Action::Deny { .. }, Request::Unsupported { .. }) => Reply::Refuse,
        (_, Request::Unsupported { .. }) => {
            return Ok(rejected(Rejection::UnsupportedRequest {}));
        }
        (Action::Deny { message, .. }, _) => Reply::Deny {
            message: message.as_deref(),
        },
        _ if unsupported(live) => return Ok(rejected(Rejection::UnsupportedRequest {})),
        (Action::Approve { mode: None, .. }, Request::Approval { input, .. }) => {
            Reply::Approve { input, mode: None }
        }
        // A mode to carry out a plan in, for a request that ends plan mode.
        (
            Action::Approve {
                mode: Some(mode), ..
            },
            Request::Approval { input, tool, .. },
        ) if driver.ends_plan(tool) => Reply::Approve {
            input,
            mode: Some(*mode),
        },
        (
            Action::ApproveAlways { .. },
            Request::Approval {
                input,
                always: Some(offer),
                ..
            },
        ) => Reply::ApproveAlways { input, offer },
        (Action::Answer { answers, .. }, Request::Question { questions }) => {
            Reply::Answer { questions, answers }
        }
        _ => return Ok(rejected(Rejection::NotFound {})),
    };
    let Some(payload) = driver.reply(&request.provider, &open.req, reply) else {
        return Ok(rejected(Rejection::NotFound {}));
    };
    let run = match writable(tx, st, session, request.run)? {
        Writable::Yes(run) => run,
        Writable::Gone => return Ok(rejected(Rejection::Expired {})),
        Writable::NotNow => return Ok(rejected(Rejection::RunUnavailable {})),
    };
    // One answer per request: another action may have answered it first.
    match outbox::enqueue_action(
        tx,
        outbox::Intent {
            id: &intent,
            session,
            run: &run,
            kind: "control",
            payload: &payload,
            action: Some(action_id),
        },
        now_ms(),
    ) {
        Ok(_) => {
            // The agent leaves plan mode with the plan approved: the
            // choice of it is spent, and a later run starts without it,
            // or in the mode the plan is carried out in. That mode is the
            // session's choice as well, so the run is given it again:
            // harmless, as the approval put the agent in it first.
            if let (
                Action::Approve { .. } | Action::ApproveAlways { .. },
                Request::Approval { tool, .. },
            ) = (action, &open.req)
                && driver.ends_plan(tool)
            {
                // Only over a mode choice the run was given, or none: one
                // made since is for the next turn.
                let mode_intent = IntentId::setting_sql(
                    "mode",
                    "sessions.session_id",
                    "sessions.current_run",
                    "sessions.mode_action",
                );
                let given =
                    format!("EXISTS (SELECT 1 FROM outbox o WHERE o.intent_id = {mode_intent})");
                match action {
                    Action::Approve {
                        mode: Some(mode), ..
                    } => tx.execute(
                        &format!(
                            "UPDATE sessions SET mode = ?2, mode_action = ?3 \
                             WHERE session_id = ?1 AND (mode_action IS NULL OR {given})"
                        ),
                        params![session, mode.as_str(), action_id.to_string()],
                    )?,
                    _ => tx.execute(
                        &format!(
                            "UPDATE sessions SET mode = NULL, mode_action = NULL \
                             WHERE session_id = ?1 AND mode = ?2 AND {given}"
                        ),
                        params![session, chasm_model::AgentMode::Plan.as_str()],
                    )?,
                };
            }
            // Who answered tells whether the user is at the agent's
            // requests, which quiets their reports (`crate::report`).
            if let Action::Approve {
                from: Some(from), ..
            }
            | Action::ApproveAlways {
                from: Some(from), ..
            }
            | Action::Deny {
                from: Some(from), ..
            }
            | Action::Answer {
                from: Some(from), ..
            } = action
            {
                tx.execute(
                    "INSERT OR IGNORE INTO agent_answers \
                     (action_id, session_id, from_session, at_ms) VALUES (?1, ?2, ?3, ?4)",
                    params![action_id.to_string(), session, from.to_string(), now_ms()],
                )?;
            }
            // A chat that tells of the request says whether it was
            // answered there or here.
            if let Action::Approve {
                chat: Some(chat), ..
            }
            | Action::Deny {
                chat: Some(chat), ..
            } = action
            {
                tx.execute(
                    "INSERT OR IGNORE INTO chat_answers (action_id, session_id, chat) \
                     VALUES (?1, ?2, ?3)",
                    params![action_id.to_string(), session, chat.to_string()],
                )?;
            }
            fx.kick = Some((session.to_owned(), run));
            Ok(done())
        }
        Err(EnqueueError::Conflict(_)) => Ok(rejected(Rejection::AlreadyResolved {})),
        Err(EnqueueError::Sqlite(e)) => Err(e),
        Err(e @ EnqueueError::TooLarge(_)) => Ok(internal(e)),
    }
}

/// Stops the process of `session`'s run `run`, not only its turn. What is
/// queued goes to the next one.
fn stop_run(
    tx: &Connection,
    fx: &mut Effects,
    session: String,
    run: String,
    now: i64,
) -> ActResult {
    match crate::stop::request_kept(tx, &session, &run, now) {
        Ok(_) => {
            fx.stops.push((session, run));
            done()
        }
        Err(e) => internal(e),
    }
}

/// The write named `intent` that stops `turn`, running with `cause`: the
/// open requests of the turn's run refused first where the agent would
/// keep waiting on them, and an active goal paused, as it would have the
/// agent start its next turn on its own. `None` if the run can't take an
/// interrupt.
pub(crate) fn interrupt_payload(
    driver: &dyn HarnessDriver,
    intent: &str,
    turn: TurnId,
    cause: &chasm_model::TurnCause,
    live: &LiveState,
) -> Option<Vec<u8>> {
    let ready = live.ready_session(turn.run);
    let native = live.native_turn.as_deref();
    let stop = driver.interrupt(intent, cause, ready, native)?;
    let mut payload = Vec::new();
    if driver.interrupt_refuses_requests() {
        for open in live.open_requests.iter().filter(|r| r.id.run == turn.run) {
            payload.extend(
                driver
                    .reply(&open.id.provider, &open.req, crate::harness::Reply::Refuse)
                    .unwrap_or_default(),
            );
        }
    }
    if live
        .goal
        .as_ref()
        .is_some_and(|g| g.status == GoalStatus::Active)
    {
        let pause = format!("{intent}:goal");
        payload.extend(
            driver
                .goal(&pause, &GoalChange::Pause {}, false, ready)
                .unwrap_or_default(),
        );
    }
    payload.extend(stop);
    Some(payload)
}

/// Commits a control write of this action's to `run`.
pub(super) fn write(
    tx: &Connection,
    intent: &str,
    session: &str,
    run: &str,
    payload: &[u8],
    action_id: ActionId,
    fx: &mut Effects,
) -> rusqlite::Result<ActResult> {
    match outbox::enqueue_action(
        tx,
        outbox::Intent {
            id: intent,
            session,
            run,
            kind: "control",
            payload,
            action: Some(action_id),
        },
        now_ms(),
    ) {
        Ok(_) => {
            fx.kick = Some((session.to_owned(), run.to_owned()));
            Ok(done())
        }
        Err(EnqueueError::Conflict(e)) => Ok(internal(e)),
        Err(EnqueueError::Sqlite(e)) => Err(e),
        Err(e @ EnqueueError::TooLarge(_)) => Ok(internal(e)),
    }
}
