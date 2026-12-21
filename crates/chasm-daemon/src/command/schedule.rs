//! Heartbeat actions.

use super::*;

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
