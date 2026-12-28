//! What the user did with the review threads of a pull request: looked at,
//! left out, chosen again or sent, and what became of the prompts that they
//! went in. Triggers keep the latter in step with the queue and the outbox
//! (`0056_review_marks.sql`).

use chasm_model::review_prompt::own_message;
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{PullRef, ReviewComment, ThreadSeen, ThreadState};
use rusqlite::{Connection, OptionalExtension, params};

/// One thing done with a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    thread: String,
    /// The thread's last comment then.
    upto: String,
    at: i64,
    did: Did,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Did {
    Chosen,
    LeftOut,
    Sent(Sent),
    /// The user looked at it, which changes nothing of the others.
    Seen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sent {
    session: SessionId,
    prompt: ActionId,
    got: Got,
    /// When it went, or was queued.
    at: i64,
}

/// Where the prompt of a sent thread got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Got {
    Queued,
    Sent,
    /// Its text was left to the draft or the stashed drafts.
    Drafted,
    /// It didn't reach the agent.
    Failed,
    /// It was taken back.
    Nowhere,
}

impl Mark {
    /// The session the thread was sent to.
    pub fn session(&self) -> Option<SessionId> {
        Some(self.sent()?.session)
    }

    fn sent(&self) -> Option<&Sent> {
        match &self.did {
            Did::Sent(sent) => Some(sent),
            _ => None,
        }
    }
}

/// What `marks` come to for a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Verdict {
    pub state: ThreadState,
    pub checked: bool,
    pub new: u32,
    pub since_sent: u32,
}

/// What `marks`, oldest first, come to for thread `id` with `comments`. It
/// goes with what is sent next unless the last thing done with it was to
/// send it or leave it out, and nobody else commented since. Once sent, it
/// says so whatever is chosen after; while it waits in a queue, a comment by
/// someone else changes nothing yet. A thread is new as a whole if its pull
/// request was looked at before it came, until it is looked at, left out or sent
/// itself. Chosen again, or with its prompt not on its way any more, it is as
/// new as before. What only waited in a queue or a draft no agent was given.
/// While the last prompt it went in didn't reach its agent, it says that, and
/// goes with what is sent next unless it is left out.
pub(super) fn judge(marks: &[Mark], id: &str, comments: &[ReviewComment]) -> Verdict {
    let its = (marks.iter().rev()).filter(|mark| {
        let dead = |sent: &Sent| matches!(sent.got, Got::Failed | Got::Nowhere);
        !mark.sent().is_some_and(dead) && mark.thread == id
    });
    let all = marks.iter().rev().filter(|mark| mark.thread == id);
    let left_out = (all.clone().find(|mark| mark.did != Did::Seen))
        .is_some_and(|mark| mark.did == Did::LeftOut);
    let failed = (all.clone().find_map(Mark::sent)).filter(|sent| sent.got == Got::Failed);
    let last = its.clone().find(|mark| mark.did != Did::Seen);
    let sent = its.clone().find_map(Mark::sent);
    let given = (its.clone()).filter(|mark| mark.sent().is_some_and(|sent| sent.got == Got::Sent));
    let waits = sent.is_some_and(|sent| sent.got == Got::Queued);
    let checked = failed.is_some() && !left_out
        || last.is_none_or(|mark| {
            mark.did == Did::Chosen || !waits && later(comments, mark).iter().any(|c| !c.mine)
        });
    let since = |mark: &Mark| later(comments, mark).len() as u32;
    let known = its.filter(|mark| mark.did != Did::Chosen);
    let looked = marks.iter().any(|mark| mark.did == Did::Seen);
    Verdict {
        state: match failed.or(sent) {
            Some(sent) => {
                let Sent {
                    session, prompt, ..
                } = *sent;
                match sent.got {
                    Got::Queued => ThreadState::Queued { session, prompt },
                    Got::Drafted => ThreadState::Drafted { session },
                    Got::Failed => ThreadState::Failed { session, prompt },
                    _ => ThreadState::Sent {
                        session,
                        prompt,
                        at_ms: sent.at,
                    },
                }
            }
            None => ThreadState::Open {},
        },
        checked,
        new: match known.map(since).min() {
            Some(new) => new,
            None if looked => comments.len() as u32,
            None => 0,
        },
        since_sent: given.map(since).min().unwrap_or(0),
    }
}

/// The comments that came after `mark`.
fn later<'a>(comments: &'a [ReviewComment], mark: &Mark) -> &'a [ReviewComment] {
    let seen = match comments.iter().position(|c| c.id == mark.upto) {
        Some(at) => at + 1,
        // The last one seen was deleted.
        None => comments.partition_point(|c| c.created_ms <= mark.at),
    };
    &comments[seen..]
}

/// What was done with `pull`'s threads, oldest first.
pub(super) fn of(db: &Connection, pull: &PullRef) -> rusqlite::Result<Vec<Mark>> {
    let mut stmt = db.prepare_cached(
        "SELECT m.thread, m.kind, m.upto, m.at, s.session_id, s.action_id, s.state, s.at \
         FROM review_marks m LEFT JOIN review_sends s ON s.action_id = m.action_id \
         WHERE m.host = ?1 AND m.owner = ?2 AND m.name = ?3 AND m.number = ?4 ORDER BY m.seq",
    )?;
    let PullRef {
        host,
        owner,
        name,
        number,
    } = pull;
    let sent = |r: &rusqlite::Row| -> rusqlite::Result<Option<Did>> {
        let (Some(session), Some(prompt)) = (
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ) else {
            return Ok(None);
        };
        let got = match r.get_ref(6)?.as_str()? {
            "queued" => Got::Queued,
            "sent" => Got::Sent,
            "drafted" => Got::Drafted,
            "failed" => Got::Failed,
            _ => Got::Nowhere,
        };
        let at = r.get(7)?;
        let ids = session.parse().ok().zip(prompt.parse().ok());
        Ok(ids.map(|(session, prompt)| {
            Did::Sent(Sent {
                session,
                prompt,
                got,
                at,
            })
        }))
    };
    let rows = stmt.query_map(params![host, owner, name, *number as i64], |r| {
        let did = match r.get_ref(1)?.as_str()? {
            "in" => Some(Did::Chosen),
            "out" => Some(Did::LeftOut),
            "seen" => Some(Did::Seen),
            _ => sent(r)?,
        };
        let Some(did) = did else {
            return Ok(None);
        };
        Ok(Some(Mark {
            thread: r.get(0)?,
            upto: r.get(2)?,
            at: r.get(3)?,
            did,
        }))
    })?;
    rows.filter_map(Result::transpose).collect()
}

/// Records that `threads` of `pull` are left out of what is sent, or chosen
/// for it again, in place of what was chosen since each was last sent. One
/// left out as it was sent is as if it hadn't been chosen again, so taking
/// its prompt back frees it.
pub(crate) fn leave_out(
    tx: &Connection,
    pull: &PullRef,
    threads: &[ThreadSeen],
    left_out: bool,
    now: i64,
) -> rusqlite::Result<()> {
    for seen in threads {
        let sent = last_send(tx, pull, &seen.thread)?;
        tx.prepare_cached(
            "DELETE FROM review_marks WHERE host = ?1 AND owner = ?2 AND name = ?3 \
             AND number = ?4 AND thread = ?5 AND kind IN ('in', 'out') AND seq > ?6",
        )?
        .execute(params![
            pull.host,
            pull.owner,
            pull.name,
            pull.number as i64,
            seen.thread,
            sent.as_ref().map_or(0, |(seq, ..)| *seq),
        ])?;
        if left_out
            && sent.is_some_and(|(_, upto, state, _)| state != "failed" && upto == seen.comment)
        {
            continue;
        }
        mark(
            tx,
            pull,
            seen,
            if left_out { "out" } else { "in" },
            None,
            now,
        )?;
    }
    Ok(())
}

/// Records that `threads` of `pull` were looked at, as far as they went; with
/// none, that it was looked at and had none.
pub(crate) fn look_at(
    tx: &Connection,
    pull: &PullRef,
    threads: &[ThreadSeen],
    now: i64,
) -> rusqlite::Result<()> {
    let none = [ThreadSeen {
        thread: String::new(),
        comment: String::new(),
        sent: None,
    }];
    for seen in if threads.is_empty() { &none } else { threads } {
        tx.prepare_cached(
            "DELETE FROM review_marks WHERE host = ?1 AND owner = ?2 AND name = ?3 \
             AND number = ?4 AND thread = ?5 AND kind = 'seen'",
        )?
        .execute(params![
            pull.host,
            pull.owner,
            pull.name,
            pull.number as i64,
            seen.thread
        ])?;
        mark(tx, pull, seen, "seen", None, now)?;
    }
    Ok(())
}

fn mark(
    tx: &Connection,
    pull: &PullRef,
    seen: &ThreadSeen,
    kind: &str,
    action: Option<ActionId>,
    now: i64,
) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT INTO review_marks (host, owner, name, number, thread, kind, upto, at, action_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        pull.host,
        pull.owner,
        pull.name,
        pull.number as i64,
        seen.thread,
        kind,
        seen.comment,
        now,
        action.map(|action| action.to_string()),
    ])
    .map(drop)
}

/// Records that the queued prompt `action` of `session` holds `threads` of a
/// pull request.
pub(crate) fn sent(
    tx: &Connection,
    (pull, threads): &(PullRef, Vec<ThreadSeen>),
    session: SessionId,
    action: ActionId,
    now: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO review_sends (action_id, session_id, state, at) \
         VALUES (?1, ?2, 'queued', ?3)",
        params![action.to_string(), session.to_string(), now],
    )?;
    for seen in threads {
        mark(tx, pull, seen, "sent", Some(action), now)?;
    }
    Ok(())
}

/// What of `text`, that of the prompt `action`, goes to the draft when the
/// prompt doesn't go to its agent: what the user wrote, as the panel has the
/// threads again, or all of it if they changed it since. An edit not saved
/// goes to the stashed drafts by itself. `None` if it holds no threads.
pub(crate) fn users_part(
    tx: &Connection,
    action: &str,
    text: &str,
) -> rusqlite::Result<Option<String>> {
    let changed: Option<bool> = tx
        .prepare_cached("SELECT edited FROM review_sends WHERE action_id = ?1")?
        .query_row([action], |r| r.get(0))
        .optional()?;
    Ok(changed.map(|changed| match changed {
        true => text.to_owned(),
        false => own_message(text),
    }))
}

/// Whether one of `threads` is queued or sent in another prompt than it was
/// seen in.
pub(crate) fn went_elsewhere(
    db: &Connection,
    (pull, threads): &(PullRef, Vec<ThreadSeen>),
) -> rusqlite::Result<bool> {
    for seen in threads {
        let last = last_send(db, pull, &seen.thread)?;
        if last.is_some_and(|(_, _, state, prompt)| {
            matches!(state.as_str(), "queued" | "sent")
                && seen.sent.map(|sent| sent.to_string()) != Some(prompt)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Where the last prompt that `thread` went in and wasn't taken back is
/// among the marks, the thread's last comment then, what became of the
/// prompt, and its ID.
fn last_send(
    db: &Connection,
    pull: &PullRef,
    thread: &str,
) -> rusqlite::Result<Option<(i64, String, String, String)>> {
    db.prepare_cached(
        "SELECT m.seq, m.upto, s.state, s.action_id FROM review_marks m \
         JOIN review_sends s ON s.action_id = m.action_id \
         WHERE m.host = ?1 AND m.owner = ?2 AND m.name = ?3 AND m.number = ?4 \
         AND m.thread = ?5 AND s.state <> 'taken' ORDER BY m.seq DESC LIMIT 1",
    )?
    .query_row(
        params![pull.host, pull.owner, pull.name, pull.number as i64, thread],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .optional()
}

/// A prompt that didn't go, whose threads went in another.
pub(crate) struct Superseded {
    pub session: String,
    /// What of it goes to the session's draft.
    pub text: String,
    /// JSON.
    pub attachments: String,
}

/// Records that `action` sends `threads`: the earlier prompts that hold one
/// and didn't go, or may not have, can't be put back or sent again any more.
/// Returns those that were sent.
pub(crate) fn supersede(
    tx: &Connection,
    (pull, threads): &(PullRef, Vec<ThreadSeen>),
    action: ActionId,
) -> rusqlite::Result<Vec<Superseded>> {
    let mut lost = Vec::new();
    for seen in threads {
        let of = params![
            pull.host,
            pull.owner,
            pull.name,
            pull.number as i64,
            seen.thread
        ];
        tx.prepare_cached(
            "DELETE FROM removed_prompts WHERE action_id IN (SELECT action_id FROM review_marks \
             WHERE host = ?1 AND owner = ?2 AND name = ?3 AND number = ?4 AND thread = ?5)",
        )?
        .execute(of)?;
        let rows: Vec<(String, String, Superseded)> = tx
            .prepare_cached(
                "SELECT s.action_id, s.intent_id, s.session_id, p.text, p.attachments \
                 FROM review_marks m JOIN review_sends s ON s.action_id = m.action_id \
                 JOIN prompts p ON p.intent_id = s.intent_id \
                 JOIN outbox o ON o.intent_id = s.intent_id \
                 WHERE m.host = ?1 AND m.owner = ?2 AND m.name = ?3 AND m.number = ?4 \
                 AND m.thread = ?5 AND o.status IN ('failed', 'unsent', 'uncertain') \
                 AND o.retired_by IS NULL ORDER BY s.seq",
            )?
            .query_map(of, |r| {
                let prompt = Superseded {
                    session: r.get(2)?,
                    text: r.get(3)?,
                    attachments: r.get(4)?,
                };
                Ok((r.get(0)?, r.get(1)?, prompt))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (prompt, intent, was) in rows {
            tx.execute(
                "UPDATE outbox SET retired_by = ?2 WHERE intent_id = ?1",
                params![intent, action.to_string()],
            )?;
            let text = users_part(tx, &prompt, &was.text)?.unwrap_or_default();
            lost.push(Superseded { text, ..was });
        }
    }
    Ok(lost)
}

/// Records that the comments of the prompt sent as `intent`, if it held any,
/// are in the queued prompt `action`, which sends it again.
pub(crate) fn sent_again(
    tx: &Connection,
    intent: &str,
    action: ActionId,
    now: i64,
) -> rusqlite::Result<()> {
    let action = action.to_string();
    tx.execute(
        "INSERT INTO review_marks (host, owner, name, number, thread, kind, upto, at, action_id) \
         SELECT m.host, m.owner, m.name, m.number, m.thread, m.kind, m.upto, ?3, ?2 \
         FROM review_marks m JOIN review_sends s ON s.action_id = m.action_id \
         WHERE s.intent_id = ?1 ORDER BY m.seq",
        params![intent, action, now],
    )?;
    tx.execute(
        "INSERT INTO review_sends (action_id, session_id, state, at, edited) \
         SELECT ?2, session_id, 'queued', ?3, edited \
         FROM review_sends WHERE intent_id = ?1",
        params![intent, action, now],
    )
    .map(drop)
}
