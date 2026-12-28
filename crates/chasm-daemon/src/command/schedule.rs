//! Heartbeat actions.

use super::*;

/// Whether `session` is the chat of an automation's run.
pub(super) fn in_run(tx: &Connection, session: &str) -> rusqlite::Result<bool> {
    Ok(crate::role::read(tx, session)? == Some(SessionRole::AutomationRun {}))
}

pub(super) fn decide(
    env: Env<'_>,
    fx: &mut Effects,
    prepared: Prepared,
    action: &Action,
) -> rusqlite::Result<ActResult> {
    let Env { tx, now, .. } = env;
    Ok(match action {
        Action::AddHeartbeat {
            session,
            prompt,
            name,
            cadence,
            expires_in_ms,
            max_runs,
            from,
        } => {
            let id = session.to_string();
            if let Some(reason) = fenced(tx, &id)? {
                return Ok(rejected(reason));
            }
            if session_row(tx, &id)?.is_none() {
                return Ok(rejected(Rejection::NotFound {}));
            }
            if cadence.repeat().is_some() && in_run(tx, &id)? {
                return Ok(rejected(Rejection::BadHeartbeat {
                    reason: "a repeating heartbeat isn't available in an automation's run: the \
                             automation's own schedule starts the next one; to wait for \
                             something, set a single wake-up with --in or --at"
                        .into(),
                }));
            }
            match crate::schedule::add(
                tx,
                &id,
                crate::schedule::NewHeartbeat {
                    prompt,
                    name: name.as_deref(),
                    cadence: cadence.clone(),
                    expires_in_ms: *expires_in_ms,
                    max_runs: *max_runs,
                },
                *from,
                prepared.kind.carry().as_ref(),
                now,
            )? {
                Ok(heartbeat) => {
                    fx.schedule = true;
                    ActResult::Done {
                        created: Some(Created::Heartbeat { id: heartbeat }),
                        draft_rev: None,
                    }
                }
                Err(reason) => rejected(Rejection::BadHeartbeat { reason }),
            }
        }
        Action::RemoveHeartbeat { session, heartbeat } => {
            if crate::schedule::remove(tx, &session.to_string(), heartbeat, now)? {
                fx.schedule = true;
                done()
            } else {
                rejected(Rejection::NotFound {})
            }
        }
        _ => unreachable!("routed to its own domain"),
    })
}
