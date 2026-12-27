//! `HandOver`: a new session of another harness that carries on a
//! session's conversation, leaving that session as it is.
//!
//! The new session runs in the source's directory. Its agent starts
//! afresh, as no harness can resume another's session, and is owed the
//! conversation ([`crate::carry`]): its first prompt carries a transcript
//! of it. The session shows that conversation above its own timeline, as
//! a fork does ([`crate::fork::seed`]): the source's items, under IDs of
//! their own, and a [`Notice::HandedOver`] naming the source, kept in
//! `session_handovers`. The transcript is made from the session's own
//! timeline, so it carries those items, and a session handed over again
//! carries them on.

use std::path::Path;

use chasm_model::{
    ActionId, Harness, Item, ItemBody, ItemId, ItemStatus, LiveState, Notice, ScopeId, SessionId,
    TurnState,
};
use chasm_protocol::{BusyReason, Rejection};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;

/// What a handover is made of, found before its transaction.
pub(crate) struct HandOver {
    pub cwd: String,
    /// The source's profile, which the new session carries on in.
    pub profile: crate::profile::Profile,
    /// The source's harness.
    pub from: Harness,
    pub ask_approvals: bool,
    /// What the new session shows above its own timeline.
    pub items: Vec<Item>,
    /// The source as `items` were copied from it, unchanged while
    /// [`Mark`] is.
    pub mark: Mark,
}

/// What changes in a session as its conversation does: its harness, its
/// latest prompt and its rewinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    harness: String,
    prompt: Option<i64>,
    rewinds: i64,
    rewind: Option<i64>,
}

/// `session`'s [`Mark`].
pub(crate) fn mark(db: &Connection, session: &str) -> rusqlite::Result<Mark> {
    db.query_row(
        "SELECT harness, (SELECT MAX(seq) FROM prompts WHERE session_id = ?1), \
         (SELECT COUNT(*) FROM session_rewinds WHERE session_id = ?1), \
         (SELECT MAX(seq) FROM session_rewinds WHERE session_id = ?1) \
         FROM sessions WHERE session_id = ?1",
        [session],
        |r| {
            Ok(Mark {
                harness: r.get(0)?,
                prompt: r.get(1)?,
                rewinds: r.get(2)?,
                rewind: r.get(3)?,
            })
        },
    )
}

/// Whether a prompt of `session`'s waits to be sent or is on its way:
/// its conversation is about to change.
pub(crate) fn prompting(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 AND status = 'queued') \
         OR EXISTS (SELECT 1 FROM outbox WHERE session_id = ?1 AND status = 'pending' \
         AND kind IN ('user', 'raw'))",
        [session],
        |r| r.get(0),
    )
}

/// The handover of `source` to an agent of `to`.
pub(crate) fn prepare(
    shared: &Shared,
    source: SessionId,
    to: Harness,
) -> Result<HandOver, Rejection> {
    let session = source.to_string();
    let cannot = |reason: String| Rejection::CannotHandOver { reason };
    let internal = |message: String| Rejection::Internal { message };
    let row: Option<(String, bool)> = shared
        .db()
        .query_row(
            "SELECT cwd, ask_approvals FROM sessions WHERE session_id = ?1",
            [&session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?;
    let (cwd, ask_approvals) = row.ok_or(Rejection::NotFound {})?;
    let from = crate::harness::session_harness(&shared.db(), &session)
        .map_err(|e| internal(e.to_string()))?;
    if from == to {
        return Err(cannot(format!("it runs {} already", to.display_name())));
    }
    let profile = crate::profile::of_session_now(shared, &session).map_err(cannot)?;
    crate::harness::startable(to, &profile).map_err(Rejection::from)?;
    if !Path::new(&cwd).is_dir() {
        return Err(cannot(format!("{cwd} is gone")));
    }
    // Its conversation as it stands: none of a turn half done, nor one
    // about to start. Taken first, the mark changes with anything that
    // could change the conversation copied after it.
    let mark = mark(&shared.db(), &session).map_err(|e| internal(e.to_string()))?;
    let live = shared.engine().live(&session).map_err(internal)?;
    if !live.open_requests.is_empty() {
        return Err(Rejection::Busy {
            reason: BusyReason::Request {},
            agent: None,
        });
    }
    if matches!(live.turn, TurnState::Running { .. }) {
        return Err(Rejection::Busy {
            reason: BusyReason::Turn {},
            agent: None,
        });
    }
    if waiting(&shared.db(), &session, &live).map_err(|e| internal(e.to_string()))? {
        return Err(Rejection::Busy {
            reason: BusyReason::Prompt {},
            agent: None,
        });
    }
    let mut items = crate::fork::copied(&crate::fork::timeline(shared, &session)?, Some(source));
    if !crate::carry::has_conversation(&items) {
        return Err(cannot("it has no conversation yet".into()));
    }
    items.push(Item {
        id: ItemId::fork_note(),
        scope: ScopeId::Main {},
        parent: None,
        turn: None,
        status: ItemStatus::Complete,
        at_ms: crate::now_ms(),
        body: ItemBody::Notice {
            notice: Notice::HandedOver {
                from: source,
                harness: from,
                title: crate::command::shown_title(&shared.db(), &session, &live),
            },
        },
    });
    Ok(HandOver {
        cwd,
        profile,
        from,
        ask_approvals,
        items,
        mark,
    })
}

/// Whether a prompt of `session`'s is queued, on its way, or written but
/// not yet a turn `live` shows.
pub(crate) fn waiting(db: &Connection, session: &str, live: &LiveState) -> rusqlite::Result<bool> {
    let run: Option<String> = db.query_row(
        "SELECT current_run FROM sessions WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )?;
    let in_flight = match &run {
        Some(run) => crate::scheduler::in_flight(db, session, run, live.last_turn)?,
        None => false,
    };
    Ok(in_flight || prompting(db, session)?)
}

/// Records `handover` of `source` as session `session`'s, made by `action`
/// in `tx`.
pub(crate) fn record(
    tx: &Connection,
    session: SessionId,
    source: SessionId,
    handover: &HandOver,
    action: ActionId,
) -> rusqlite::Result<()> {
    let items = serde_json::to_string(&handover.items).expect("items encode");
    // The new agent carries on the conversation, so its wake-ups too.
    crate::schedule::move_session(tx, &source.to_string(), &session.to_string())?;
    tx.execute(
        "INSERT INTO session_handovers (session_id, action_id, source_session, \
         source_harness, items) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            session.to_string(),
            action.to_string(),
            source.to_string(),
            handover.from.as_str(),
            items
        ],
    )
    .map(drop)
}

/// The action that handed `session` over and the harness it came from,
/// if it was handed over.
pub(crate) fn origin(
    db: &Connection,
    session: &str,
) -> rusqlite::Result<Option<(ActionId, Harness)>> {
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT action_id, source_harness FROM session_handovers WHERE session_id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let bad = |what: &str| rusqlite::Error::InvalidColumnName(what.to_owned());
    row.map(|(action, harness)| {
        Ok((
            action.parse().map_err(|_| bad("action_id"))?,
            Harness::parse(&harness).ok_or_else(|| bad("source_harness"))?,
        ))
    })
    .transpose()
}
