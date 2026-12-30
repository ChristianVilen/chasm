//! Prompt, queue and draft actions.

use super::*;
use crate::queue_edit;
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
    Ok(match action {
        Action::SetDraft {
            session,
            text,
            attachments,
            base_rev,
        } => {
            if let Err(reason) = attach::check_refs(attachments) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            let session = session.to_string();
            let current = draft(tx, &session)?.unwrap_or(empty_draft());
            if current.rev != *base_rev {
                return Ok(rejected(Rejection::DraftConflict { current }));
            }
            let rev = DraftRev(current.rev.0 + 1);
            set_draft(tx, &session, rev, text, attachments)?;
            ActResult::Done {
                created: None,
                draft_rev: Some(rev),
            }
        }
        Action::StashDraft {
            session,
            text,
            attachments,
            consumes_draft_rev,
        } => {
            if text.trim().is_empty() && attachments.is_empty() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            if let Err(reason) = attach::check_refs(attachments) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            let session = session.to_string();
            let mut draft_rev = None;
            if let Some(rev) = consumes_draft_rev {
                let current = draft(tx, &session)?.unwrap_or(empty_draft());
                if current.rev != *rev {
                    return Ok(rejected(Rejection::DraftConflict { current }));
                }
                let next = DraftRev(rev.0 + 1);
                set_draft(tx, &session, next, "", &[])?;
                draft_rev = Some(next);
            }
            push_stash(tx, &session, action_id, text, attachments, now)?;
            ActResult::Done {
                created: None,
                draft_rev,
            }
        }
        Action::RestoreStashed {
            session,
            stash,
            base_rev,
        } => {
            let session = session.to_string();
            let Some((text, attachments)) = stashed(tx, &session, *stash)? else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let current = draft(tx, &session)?.unwrap_or(empty_draft());
            if current.rev != *base_rev {
                return Ok(rejected(Rejection::DraftConflict { current }));
            }
            if let Err(reason) = attach::check_refs(&attachments) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            drop_stash(tx, &session, *stash)?;
            if !current.is_blank() {
                push_stash(
                    tx,
                    &session,
                    action_id,
                    &current.text,
                    &current.attachments,
                    now,
                )?;
            }
            let rev = DraftRev(current.rev.0 + 1);
            set_draft(tx, &session, rev, &text, &attachments)?;
            ActResult::Done {
                created: None,
                draft_rev: Some(rev),
            }
        }
        Action::DropStashed { session, stash } => {
            if !drop_stash(tx, &session.to_string(), *stash)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            done()
        }
        Action::Send {
            session,
            text,
            attachments,
            mode,
            consumes_draft_rev,
            from,
            no_report,
        } => {
            let sending = Sending {
                session: *session,
                text,
                attachments,
                mode: *mode,
                consumes_draft_rev: *consumes_draft_rev,
                from: *from,
                no_report: *no_report,
            };
            return send(env, fx, prepared, sending);
        }
        Action::SendReview {
            session,
            text,
            mode,
            threads,
        } => {
            if marks::went_elsewhere(tx, threads)? {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            let sending = Sending {
                session: *session,
                text,
                attachments: &[],
                mode: *mode,
                consumes_draft_rev: None,
                from: None,
                no_report: false,
            };
            let result = send(env, fx, prepared, sending)?;
            if matches!(result, ActResult::Done { .. }) {
                for was in marks::supersede(tx, threads, action_id)? {
                    let attachments = attach::from_json(&was.attachments);
                    draft_prepend(tx, &was.session, &was.text, &attachments)?;
                    fx.retired.extend(was.session.parse::<SessionId>().ok());
                }
                marks::sent(tx, threads, *session, action_id, now)?;
            }
            result
        }
        Action::LeaveOutThreads {
            pull,
            threads,
            left_out,
        } => {
            marks::leave_out(tx, pull, threads, *left_out, now)?;
            done()
        }
        Action::LookedAtThreads { pull, threads } => {
            marks::look_at(tx, pull, threads, now)?;
            done()
        }
        Action::Resend { session, intent_id } | Action::Discard { session, intent_id } => {
            let session = session.to_string();
            // Only prompts are sent again or discarded.
            type Row = (
                String,
                Option<String>,
                String,
                String,
                Option<String>,
                bool,
                Option<i64>,
            );
            let row: Option<Row> = tx
                .query_row(
                    "SELECT o.status, o.retired_by, p.text, p.attachments, p.source, p.goal, \
                     p.finding_cutoff FROM outbox o JOIN prompts p ON p.intent_id = o.intent_id \
                     WHERE o.intent_id = ?1 AND o.session_id = ?2",
                    [intent_id, &session],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                        ))
                    },
                )
                .optional()?;
            let Some((status, retired, text, attachments, from, goal, cutoff)) = row else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            if retired.is_some() || !matches!(status.as_str(), "uncertain" | "failed" | "unsent") {
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            if matches!(action, Action::Resend { .. })
                && let Some(reason) = fenced(tx, &session)?
            {
                return Ok(rejected(reason));
            }
            tx.execute(
                "UPDATE outbox SET retired_by = ?1 WHERE intent_id = ?2",
                params![action_id.to_string(), intent_id],
            )?;
            if matches!(action, Action::Resend { .. }) {
                if goal {
                    queue_goal(tx, now, action_id, &session, &text)?;
                    fx.poke = true;
                    return Ok(done());
                }
                let attachments = attach::from_json(&attachments);
                queue(
                    tx,
                    now,
                    Prompt {
                        action_id,
                        session: &session,
                        text: &text,
                        attachments: &attachments,
                        mode: SendMode::Queue,
                        // Sent again for whoever sent it.
                        from: from.as_deref().and_then(crate::prompts::source),
                    },
                )?;
                // About the findings it was sent about.
                set_finding_cutoff(tx, action_id, cutoff)?;
                marks::sent_again(tx, intent_id, action_id, now)?;
                fx.poke = true;
            }
            done()
        }
        Action::EditQueued { session, prompt } => {
            let session = session.to_string();
            let (text, attachments) = match queued_text(tx, &session, *prompt)? {
                Ok(queued) => queued,
                Err(reason) => return Ok(rejected(reason)),
            };
            if !editable_queued(tx, &session, *prompt)? {
                return Ok(rejected(Rejection::Unsupported {}));
            }
            queue_edit::begin(tx, &session, action_id, *prompt, &text, &attachments, now)?;
            // The scheduler takes up when the edit is abandoned.
            fx.poke = true;
            done()
        }
        Action::SetQueuedEdit {
            session,
            edit,
            text,
            attachments,
            base_rev,
        } => {
            if let Err(reason) = attach::check_refs(attachments) {
                return Ok(rejected(Rejection::BadAttachment { reason }));
            }
            let session = session.to_string();
            let open = match queue_edit::at(tx, &session, *edit, *base_rev)? {
                Ok(open) => open,
                Err(Rejection::NotFound {}) => {
                    queue_edit::keep_late(tx, &session, *edit, text, attachments, now)?;
                    return Ok(done());
                }
                Err(reason) => return Ok(rejected(reason)),
            };
            let was = match queued_text(tx, &session, open.prompt)? {
                Ok(queued) => queued,
                Err(reason) => return Ok(rejected(reason)),
            };
            let rev = queue_edit::change(tx, &open, &was, text, attachments, now)?;
            fx.poke = true;
            ActResult::Done {
                created: None,
                draft_rev: Some(rev),
            }
        }
        Action::SaveQueuedEdit {
            session,
            edit,
            text,
            attachments,
            base_rev,
        } => {
            let session = session.to_string();
            let open = match queue_edit::at(tx, &session, *edit, *base_rev)? {
                Ok(open) => open,
                Err(reason) => return Ok(rejected(reason)),
            };
            if text.trim().is_empty() && attachments.is_empty() {
                return Ok(rejected(Rejection::BadAttachment {
                    reason: "a queued prompt can't be empty".into(),
                }));
            }
            let harness = crate::harness::session_harness(tx, &session)?;
            let command = harness.context_command(text);
            if matches!(harness, Harness::Codex | Harness::Agy)
                && command.is_some()
                && !attachments.is_empty()
            {
                return Ok(rejected(Rejection::BadAttachment {
                    reason: format!("{} can't take attachments", text.trim()),
                }));
            }
            let content = match prepared.kind.send() {
                Ok(content) => content,
                Err(reason) => return Ok(rejected(reason)),
            };
            if let Err(reason) = fits_a_write(tx, config, &session, open.prompt, &content)? {
                return Ok(rejected(reason));
            }
            tx.execute(
                "UPDATE prompts SET text = ?3, attachments = ?4, \
                 mode = CASE WHEN ?5 THEN 'queue' ELSE mode END \
                 WHERE session_id = ?1 AND action_id = ?2 AND status = 'queued'",
                params![
                    session,
                    open.prompt.to_string(),
                    text,
                    attach::to_json(attachments),
                    command.is_some(),
                ],
            )?;
            // As for a message sent now: it carries the findings there are,
            // and a context command none.
            let cutoff = match command {
                Some(_) => None,
                None => crate::watches::carry::cutoff(tx, &session)?,
            };
            set_finding_cutoff(tx, open.prompt, cutoff)?;
            crate::prompts::remember(tx, &session, text)?;
            queue_edit::end(tx, &session, *edit)?;
            fx.poke = true;
            done()
        }
        Action::CancelQueuedEdit { session, edit } => {
            if !queue_edit::end(tx, &session.to_string(), *edit)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            fx.poke = true;
            done()
        }
        Action::SendQueuedNow { session, prompt } => {
            let session = session.to_string();
            if let Err(reason) = queued_text(tx, &session, *prompt)? {
                return Ok(rejected(reason));
            }
            if let Some(reason) = fenced(tx, &session)? {
                return Ok(rejected(reason));
            }
            if unsupported(live) {
                return Ok(rejected(Rejection::UnsupportedRequest {}));
            }
            // Sent while the current run has ended, it resumes the session
            // as a new prompt would.
            let resume_from = resume_mark(tx, &session)?;
            queue_edit::let_go(tx, &session, *prompt)?;
            // First in the queue, below every prompt's `seq`, those that
            // can be put back too, and a steer.
            tx.execute(
                "UPDATE prompts SET mode = 'steer', resume_from = coalesce(?3, resume_from), \
                 seq = (SELECT min(seq) - 1 FROM (SELECT seq FROM prompts \
                   UNION ALL SELECT seq FROM removed_prompts)) \
                 WHERE session_id = ?1 AND action_id = ?2 AND status = 'queued'",
                params![session, prompt.to_string(), resume_from],
            )?;
            fx.poke = true;
            done()
        }
        Action::RemoveQueued { session, prompt } => {
            let session = session.to_string();
            let (text, attachments) = match queued_text(tx, &session, *prompt)? {
                Ok(queued) => queued,
                Err(reason) => return Ok(rejected(reason)),
            };
            let draft_rev = match marks::users_part(tx, &prompt.to_string(), &text)? {
                Some(part) => Some(draft_prepend(tx, &session, &part, &attachments)?),
                None => None,
            };
            queue_edit::remove(tx, &session, *prompt, now)?;
            // The rest of the queue may go now.
            fx.poke = true;
            ActResult::Done {
                created: None,
                draft_rev,
            }
        }
        Action::RestoreQueued { session, prompt } => {
            let session = session.to_string();
            if let Some(reason) = fenced(tx, &session)? {
                return Ok(rejected(reason));
            }
            let resume_from = resume_mark(tx, &session)?;
            let Some((text, attachments)) = queue_edit::removed(tx, &session, *prompt)? else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            // What removing it left in the draft is in the queue again.
            let part = marks::users_part(tx, &prompt.to_string(), &text)?;
            if let Some(part) = part.filter(|part| !part.is_empty() || !attachments.is_empty())
                && !draft_unprepend(tx, &session, &part, &attachments)?
            {
                // The user changed or sent it: it would go twice.
                return Ok(rejected(Rejection::AlreadyResolved {}));
            }
            queue_edit::restore(tx, &session, *prompt, resume_from.as_deref())?;
            fx.poke = true;
            done()
        }
        Action::MoveQueued {
            session,
            prompt,
            to,
        } => {
            let session = session.to_string();
            let (QueuePlace::Before(anchor) | QueuePlace::After(anchor)) = *to;
            for id in [*prompt, anchor] {
                if let Err(reason) = queued_text(tx, &session, id)? {
                    return Ok(rejected(reason));
                }
            }
            if anchor == *prompt {
                return Ok(rejected(Rejection::NotFound {}));
            }
            move_queued(tx, &session, *prompt, *to)?;
            // The head of the queue may have changed.
            fx.poke = true;
            done()
        }
        _ => unreachable!("routed to its own domain"),
    })
}

/// What [`Action::Send`] and [`Action::SendReview`] send.
struct Sending<'a> {
    session: SessionId,
    text: &'a str,
    attachments: &'a [Attachment],
    mode: SendMode,
    consumes_draft_rev: Option<DraftRev>,
    from: Option<SessionId>,
    no_report: bool,
}

/// Queues a prompt, or carries out the context command it is.
fn send(
    env: Env<'_>,
    fx: &mut Effects,
    prepared: Prepared,
    sending: Sending<'_>,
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
        begins,
        kind,
        ..
    } = prepared;
    let Sending {
        session,
        text,
        attachments,
        mode,
        consumes_draft_rev,
        from,
        no_report,
    } = sending;
    if let Some(reason) = fenced(tx, &session.to_string())? {
        return Ok(rejected(reason));
    }
    if unsupported(live) {
        return Ok(rejected(Rejection::UnsupportedRequest {}));
    }
    let session = session.to_string();
    if let Some(batch) = chasm_model::async_questions::replies(text) {
        let open = open_pending_questions(tx, &session, live)?;
        if !batch.iter().all(|r| open.iter().any(|q| q.id == r.id)) {
            return Ok(rejected(Rejection::AlreadyResolved {}));
        }
    }
    // The user's own prompt ends a snooze, except one until woken;
    // an agent's leaves it, so a coordinator doesn't undo the
    // snooze of a worker it prompts. Ended only if the prompt is
    // accepted.
    if from.is_none() {
        crate::disposition::wake_for_prompt(tx, &session)?;
    }
    let harness = crate::harness::session_harness(tx, &session)?;
    let mut draft_rev = None;
    if let Some(rev) = consumes_draft_rev {
        let current = draft(tx, &session)?.unwrap_or(empty_draft());
        if current.rev != rev {
            return Ok(rejected(Rejection::DraftConflict { current }));
        }
        let next = DraftRev(rev.0 + 1);
        set_draft(tx, &session, next, "", &[])?;
        draft_rev = Some(next);
    }
    let command = matches!(harness, Harness::Codex | Harness::Agy)
        .then(|| harness.context_command(text))
        .flatten();
    if command.is_some() && !attachments.is_empty() {
        return Ok(rejected(Rejection::BadAttachment {
            reason: format!("{} can't take attachments", text.trim()),
        }));
    }
    let compacting = from.is_none() && command == Some(chasm_model::ContextCommand::Compact);
    // The open thread compacts now. Without one, the compaction
    // queues as a prompt would, starting or resuming the run, and
    // goes once its thread is open ([`crate::scheduler`]).
    if compacting && compacts_now(tx, &session, live)? {
        return compact(env, fx, &session, draft_rev);
    }
    // Codex starts its new thread, agy its new session, and Codex
    // compacts, between turns, never in one.
    let mode = match command {
        Some(chasm_model::ContextCommand::Clear) => SendMode::Queue,
        _ if compacting => SendMode::Queue,
        _ => mode,
    };
    // A prompt to a session with no live run starts one.
    if !matches!(live.run, RunState::Running { .. })
        && let Err(reason) = startable_now(tx, config, &session)?
    {
        return Ok(rejected(reason));
    }
    let content = match kind.send() {
        Ok(content) => content,
        Err(reason) => return Ok(rejected(reason)),
    };
    if let Err(reason) = fits_a_write(tx, config, &session, action_id, &content)? {
        return Ok(rejected(reason));
    }
    if let Some(owner) = &owner
        && !prompted(tx, &session)?
    {
        remember_harness(tx, &owner.project, harness)?;
        fx.projects = true;
    }
    if let Err(reason) = begin_side_chat(tx, fx, &session, begins)? {
        return Ok(rejected(reason));
    }
    queue(
        tx,
        now,
        Prompt {
            action_id,
            session: &session,
            text,
            attachments,
            mode,
            from: from.map(|session| PromptSource::Agent { session, no_report }),
        },
    )?;
    // The user's own message carries the findings there are as it
    // is sent; a context command carries none.
    if from.is_none() && harness.context_command(text).is_none() {
        let cutoff = crate::watches::carry::cutoff(tx, &session)?;
        set_finding_cutoff(tx, action_id, cutoff)?;
    }
    fx.poke = true;
    Ok(ActResult::Done {
        created: None,
        draft_rev,
    })
}

/// Whether a manual compaction goes to the running run's open thread
/// now, rather than queue to start or resume a run. A run being stopped
/// for idling is resumed from, as for a prompt.
fn compacts_now(tx: &Connection, session: &str, live: &LiveState) -> rusqlite::Result<bool> {
    Ok(match live.run {
        RunState::Running { run } => {
            live.ready_session(run).is_some() && resume_mark(tx, session)?.is_none()
        }
        _ => false,
    })
}

/// A manual compaction runs only on the idle thread the user is looking
/// at. It has no prompt input, even when the user presses the steer key.
fn compact(
    env: Env<'_>,
    fx: &mut Effects,
    session: &str,
    draft_rev: Option<DraftRev>,
) -> rusqlite::Result<ActResult> {
    let Env {
        tx,
        st,
        live,
        action_id,
        ..
    } = env;
    let RunState::Running { run } = live.run else {
        return Ok(rejected(Rejection::RunUnavailable {}));
    };
    let (Some(thread), Writable::Yes(run_id)) =
        (live.ready_session(run), writable(tx, st, session, run)?)
    else {
        return Ok(rejected(Rejection::RunUnavailable {}));
    };
    if let Err(reason) = session::quiet(env, session)? {
        return Ok(rejected(reason));
    }
    let prefix = IntentId::compact_prefix(session, &run_id, &turn_key(live.last_turn));
    let intent = format!("{prefix}{action_id}");
    let request = chasm_codex::wire::compact(&crate::harness::rpc_id(&intent), thread);
    let payload = chasm_codex::wire::line(&request);
    let result = attention::write(tx, &intent, session, &run_id, &payload, action_id, fx)?;
    if !matches!(result, ActResult::Done { .. }) {
        return Ok(result);
    }
    Ok(ActResult::Done {
        created: None,
        draft_rev,
    })
}

/// The text and attachments of the prompt the `Send` action `prompt`
/// queued, if it is still queued: else `AlreadyResolved` if it went to the
/// agent, `NotFound` if it is gone.
pub(super) fn queued_text(
    tx: &Connection,
    session: &str,
    prompt: ActionId,
) -> rusqlite::Result<Result<(String, Vec<Attachment>), Rejection>> {
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT status, text, attachments FROM prompts \
             WHERE session_id = ?1 AND action_id = ?2",
            [session, &prompt.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(match row {
        Some((status, text, attachments)) if status == "queued" => {
            Ok(attach::editable(text, attach::from_json(&attachments)))
        }
        Some(_) => Err(Rejection::AlreadyResolved {}),
        None => Err(Rejection::NotFound {}),
    })
}

/// Whether the queued `prompt` can be edited ([`queue_edit::EDITABLE`]).
fn editable_queued(tx: &Connection, session: &str, prompt: ActionId) -> rusqlite::Result<bool> {
    tx.query_row(
        &format!(
            "SELECT {} FROM prompts WHERE session_id = ?1 AND action_id = ?2",
            queue_edit::EDITABLE
        ),
        [session, &prompt.to_string()],
        |r| r.get(0),
    )
}

/// Refuses `content`, the prompt `id` for `session`, if it is too long to
/// write to its agent.
fn fits_a_write(
    tx: &Connection,
    config: &chasm_config::Config,
    session: &str,
    id: ActionId,
    content: &[chasm_model::PromptContent],
) -> rusqlite::Result<Result<(), Rejection>> {
    let env = crate::profile::of_session(tx, config, session)
        .map(|p| p.harness_env())
        .unwrap_or_default();
    let fits = crate::harness::prompt_fits(driver_of(tx, session)?, id, content, MAX_WRITE, &env);
    Ok(fits.then_some(()).ok_or_else(|| Rejection::BadAttachment {
        reason: format!("the prompt is over the {MAX_WRITE}-byte limit"),
    }))
}

/// Takes a queued prompt off the queue for good.
pub(super) fn unqueue(tx: &Connection, session: &str, prompt: ActionId) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM prompts WHERE session_id = ?1 AND action_id = ?2 AND status = 'queued'",
        [session, &prompt.to_string()],
    )
    .map(drop)
}

/// Moves the session's queued `prompt` next to the queued prompt `to`
/// names, both known to be queued. The queued prompts keep their `seq`s,
/// which order the queue, handed out again in the new order.
pub(crate) fn move_queued(
    tx: &Connection,
    session: &str,
    prompt: ActionId,
    to: QueuePlace,
) -> rusqlite::Result<()> {
    let rows: Vec<(i64, String)> = tx
        .prepare_cached(
            "SELECT seq, action_id FROM prompts \
             WHERE session_id = ?1 AND status = 'queued' ORDER BY seq",
        )?
        .query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let (moved, (anchor, after)) = (
        prompt.to_string(),
        match to {
            QueuePlace::Before(a) => (a.to_string(), false),
            QueuePlace::After(a) => (a.to_string(), true),
        },
    );
    let mut order: Vec<&str> = rows
        .iter()
        .map(|(_, a)| a.as_str())
        .filter(|a| *a != moved)
        .collect();
    let at = order
        .iter()
        .position(|a| *a == anchor)
        .map_or(order.len(), |i| i + usize::from(after));
    order.insert(at, &moved);
    let moved: Vec<(i64, &str)> = rows
        .iter()
        .zip(&order)
        .filter(|((_, was), now)| was != *now)
        .map(|((seq, _), now)| (*seq, *now))
        .collect();
    // `seq` is the primary key: each row that moves steps aside, below all
    // of them, before taking its new one.
    let below: i64 = tx.query_row("SELECT min(seq) - 1 FROM prompts", [], |r| r.get(0))?;
    let mut set = tx.prepare_cached("UPDATE prompts SET seq = ?1 WHERE action_id = ?2")?;
    for (i, (_, action)) in moved.iter().enumerate() {
        set.execute(params![below - i as i64, action])?;
    }
    for (seq, action) in &moved {
        set.execute(params![seq, action])?;
    }
    Ok(())
}

pub(super) fn set_draft(
    tx: &Connection,
    session: &str,
    rev: DraftRev,
    text: &str,
    attachments: &[Attachment],
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO drafts (session_id, rev, text, attachments) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (session_id) DO UPDATE SET rev = excluded.rev, text = excluded.text, \
         attachments = excluded.attachments",
        params![session, rev.0 as i64, text, attach::to_json(attachments)],
    )
    .map(drop)
}

/// The session's stashed drafts, newest first, as the composer takes them
/// back ([`attach::editable`]).
pub(super) fn stash(db: &Connection, session: &str) -> rusqlite::Result<Vec<StashedDraft>> {
    let mut stmt = db.prepare_cached(
        "SELECT stash_id, text, attachments, stashed_at FROM draft_stash \
         WHERE session_id = ?1 ORDER BY seq DESC",
    )?;
    stmt.query_map([session], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get(1)?,
            r.get::<_, String>(2)?,
            r.get(3)?,
        ))
    })?
    .filter_map(|row| match row {
        Ok((id, text, attachments, stashed_ms)) => {
            let (text, attachments) = attach::editable(text, attach::from_json(&attachments));
            Some(Ok(StashedDraft {
                id: id.parse().ok()?,
                text,
                attachments,
                stashed_ms,
            }))
        }
        Err(e) => Some(Err(e)),
    })
    .collect()
}

/// Sets `text` and `attachments` aside as the session's newest stashed
/// draft, named `id`.
pub(super) fn push_stash(
    tx: &Connection,
    session: &str,
    id: ActionId,
    text: &str,
    attachments: &[Attachment],
    now: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id.to_string(),
            session,
            text,
            attach::to_json(attachments),
            now
        ],
    )
    .map(drop)
}

/// The text and attachments of the session's stashed draft `id`, if it is
/// there, as the composer takes them back ([`attach::editable`]).
pub(super) fn stashed(
    tx: &Connection,
    session: &str,
    id: ActionId,
) -> rusqlite::Result<Option<(String, Vec<Attachment>)>> {
    tx.query_row(
        "SELECT text, attachments FROM draft_stash WHERE session_id = ?1 AND stash_id = ?2",
        [session, &id.to_string()],
        |r| {
            Ok(attach::editable(
                r.get(0)?,
                attach::from_json(&r.get::<_, String>(1)?),
            ))
        },
    )
    .optional()
}

/// Deletes the session's stashed draft `id`; whether it was there.
pub(super) fn drop_stash(tx: &Connection, session: &str, id: ActionId) -> rusqlite::Result<bool> {
    tx.execute(
        "DELETE FROM draft_stash WHERE session_id = ?1 AND stash_id = ?2",
        [session, &id.to_string()],
    )
    .map(|n| n > 0)
}

/// Puts `text` and `attachments` into the session's draft, above what it
/// holds, as a new revision, unless there is neither. The draft's revision.
pub(crate) fn draft_prepend(
    tx: &Connection,
    session: &str,
    text: &str,
    attachments: &[Attachment],
) -> rusqlite::Result<DraftRev> {
    let current = draft(tx, session)?.unwrap_or(empty_draft());
    if text.trim().is_empty() && attachments.is_empty() {
        return Ok(current.rev);
    }
    let text = match current.text.trim() {
        "" => text.to_owned(),
        _ => format!("{text}\n\n{}", current.text),
    };
    let mut all = attachments.to_vec();
    all.extend(current.attachments);
    let rev = DraftRev(current.rev.0 + 1);
    set_draft(tx, session, rev, &text, &all)?;
    Ok(rev)
}

/// Puts the prompts the user queued for `session` after the one of row
/// `since` back into its draft, above what it holds, so that none is sent.
/// Review threads in one go to the panel instead.
/// Prompts queued before, and those of agents and chasm, stay queued, for
/// the run there is now.
pub(crate) fn queued_to_draft(tx: &Connection, session: &str, since: i64) -> rusqlite::Result<()> {
    let taken: Vec<(String, String, String)> = tx
        .prepare(
            "SELECT text, attachments, action_id FROM prompts \
             WHERE session_id = ?1 AND status = 'queued' \
             AND source IS NULL AND seq > ?2 ORDER BY seq",
        )?
        .query_map(params![session, since], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if !taken.is_empty() {
        let mut texts = Vec::new();
        for (text, _, action) in &taken {
            texts.push(marks::users_part(tx, action, text)?.unwrap_or_else(|| text.clone()));
        }
        texts.retain(|text| !text.trim().is_empty());
        let attachments: Vec<Attachment> = (taken.iter())
            .flat_map(|(_, attachments, _)| attach::from_json(attachments))
            .collect();
        draft_prepend(tx, session, &texts.join("\n\n"), &attachments)?;
    }
    tx.execute(
        "DELETE FROM prompts WHERE session_id = ?1 AND status = 'queued' \
         AND source IS NULL AND seq > ?2",
        params![session, since],
    )?;
    if let Some(run) = resume_mark(tx, session)? {
        tx.execute(
            "UPDATE prompts SET resume_from = ?2 WHERE session_id = ?1 AND status = 'queued'",
            params![session, run],
        )?;
    }
    Ok(())
}

/// Takes `text` and `attachments`, which [`draft_prepend`] put into the
/// session's draft, back out of it, as a new revision, if the draft still
/// starts with them as they were put there. Whether it did.
pub(crate) fn draft_unprepend(
    tx: &Connection,
    session: &str,
    text: &str,
    attachments: &[Attachment],
) -> rusqlite::Result<bool> {
    let Some(current) = draft(tx, session)? else {
        return Ok(false);
    };
    let rest = match current.text.strip_prefix(text) {
        Some("") => "",
        Some(rest) => match rest.strip_prefix("\n\n") {
            Some(rest) => rest,
            None => return Ok(false),
        },
        None => return Ok(false),
    };
    if !current.attachments.starts_with(attachments) {
        return Ok(false);
    }
    let left = &current.attachments[attachments.len()..];
    set_draft(tx, session, DraftRev(current.rev.0 + 1), rest, left)?;
    Ok(true)
}

/// A prompt to queue for `session`; `from` is who sent it, if the user
/// didn't.
pub(crate) struct Prompt<'a> {
    pub action_id: ActionId,
    pub session: &'a str,
    pub text: &'a str,
    pub attachments: &'a [Attachment],
    pub mode: SendMode,
    pub from: Option<PromptSource>,
}

/// A prompt chasm itself sends to `session`.
pub(crate) struct SystemPrompt<'a> {
    pub session: SessionId,
    pub action_id: ActionId,
    pub text: &'a str,
    pub source: &'a PromptSource,
    pub mode: SendMode,
}

pub(super) fn queue_goal(
    tx: &Connection,
    now: i64,
    action: ActionId,
    session: &str,
    text: &str,
) -> rusqlite::Result<()> {
    queue(
        tx,
        now,
        Prompt {
            action_id: action,
            session,
            text,
            attachments: &[],
            mode: SendMode::Queue,
            from: None,
        },
    )?;
    tx.execute(
        "UPDATE prompts SET goal = 1 WHERE action_id = ?1",
        [action.to_string()],
    )?;
    Ok(())
}

/// Gives `session` what `begins` says it starts from, if it is a side chat
/// about to be queued its first prompt.
pub(super) fn begin_side_chat(
    tx: &Connection,
    fx: &mut Effects,
    session: &str,
    begins: Result<Option<Box<crate::side_chat::Context>>, Rejection>,
) -> rusqlite::Result<Result<(), Rejection>> {
    let start = match begins {
        Ok(start) => start,
        Err(reason) => return Ok(Err(reason)),
    };
    if let Some(start) = start {
        fx.reseeded = crate::side_chat::record_begun(tx, session, &start)?;
    }
    Ok(Ok(()))
}

/// Records the newest finding there was when the user sent the prompt
/// `action` ([`crate::watches::carry`]).
fn set_finding_cutoff(
    tx: &Connection,
    action: ActionId,
    cutoff: Option<i64>,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE prompts SET finding_cutoff = ?2 WHERE action_id = ?1",
        params![action.to_string(), cutoff],
    )?;
    Ok(())
}

/// Queues `prompt`. Only the user's own prompts are kept for the composer to
/// recall. Sent while the session's current run has ended, or
/// is being stopped for idling, it marks that run to be resumed from,
/// durably with the prompt.
pub(crate) fn queue(tx: &Connection, now: i64, prompt: Prompt<'_>) -> rusqlite::Result<()> {
    let Prompt {
        action_id,
        session,
        text,
        attachments,
        mode,
        from,
    } = prompt;
    let resume_from = resume_mark(tx, session)?;
    tx.execute(
        "INSERT INTO prompts \
         (action_id, session_id, text, attachments, mode, status, queued_at, resume_from, \
          source) \
         VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8)",
        params![
            action_id.to_string(),
            session,
            text,
            attach::to_json(attachments),
            mode_str(mode),
            now,
            resume_from,
            from.as_ref().map(crate::prompts::source_text),
        ],
    )?;
    if let Some(PromptSource::Agent {
        session: sender,
        no_report: false,
    }) = from
        && let Ok(worker) = session.parse::<SessionId>()
        && worker != sender
    {
        crate::report::enroll_turn_obligation(tx, worker, sender, action_id, now)?;
    }
    match from {
        Some(_) => Ok(()),
        None => {
            crate::automation::replied(tx, session, now)?;
            crate::prompts::remember(tx, session, text)
        }
    }
}

/// Queues a prompt chasm itself sends to `session`, as `Action::Send`
/// would queue the user's: refused for a session that is archived or being
/// stopped, whose harness can't run, or when the prompt is too long to
/// write, and for an automation's run the user stopped, until they write in
/// it, as for an archived one. One sent while the session's run has ended resumes it. The
/// caller pokes the scheduler once its transaction commits.
pub(crate) fn queue_system_prompt(
    tx: &Connection,
    config: &chasm_config::Config,
    paths: &chasm_core::channel::ChannelPaths,
    live: &LiveState,
    now: i64,
    prompt: SystemPrompt<'_>,
) -> rusqlite::Result<Result<(), Rejection>> {
    let SystemPrompt {
        session,
        action_id,
        text,
        source,
        mode,
    } = prompt;
    let id = session.to_string();
    if let Some(reason) = fenced(tx, &id)? {
        return Ok(Err(reason));
    }
    if crate::automation::stopped(tx, &id)? {
        return Ok(Err(Rejection::Archived {}));
    }
    if !matches!(live.run, RunState::Running { .. })
        && let Err(reason) = startable_now(tx, config, &id)?
    {
        return Ok(Err(reason));
    }
    let content = attach::content(paths, text, &[]);
    if let Err(reason) = fits_a_write(tx, config, &id, action_id, &content)? {
        return Ok(Err(reason));
    }
    queue(
        tx,
        now,
        Prompt {
            action_id,
            session: &id,
            text,
            attachments: &[],
            mode,
            from: Some(source.clone()),
        },
    )?;
    Ok(Ok(()))
}

/// The run a prompt sent to `session` now asks to be resumed from: its
/// current run, if it has ended or is being stopped for idling or by a
/// rewind.
pub(super) fn resume_mark(tx: &Connection, session: &str) -> rusqlite::Result<Option<String>> {
    let current = session_row(tx, session)?.and_then(|(_, run)| run);
    let Some(run) = current else {
        return Ok(None);
    };
    let going = seal::ended(tx, session, &run)?.is_some()
        || stop::is_idle_stop(tx, session, &run)?
        || match crate::source::parse_run(&run) {
            Some(seq) => {
                stop::is_stopped(tx, session, seq)? && crate::rewind::stops(tx, session, seq)?
            }
            None => false,
        };
    Ok(going.then_some(run))
}
