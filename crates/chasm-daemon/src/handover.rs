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
    ActionId, Harness, Item, ItemBody, ItemId, ItemStatus, Notice, ScopeId, SessionId, TurnState,
};
use chasm_protocol::{BusyReason, Rejection};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;

/// What a handover is made of, found before its transaction.
pub(crate) struct HandOver {
    pub cwd: String,
    /// The source's harness.
    pub from: Harness,
    pub ask_approvals: bool,
    /// What the new session shows above its own timeline.
    pub items: Vec<Item>,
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
    crate::harness::startable(to).map_err(Rejection::from)?;
    if !Path::new(&cwd).is_dir() {
        return Err(cannot(format!("{cwd} is gone")));
    }
    // Its conversation as it stands: none of a turn half done.
    let live = shared.engine().live(&session).map_err(internal)?;
    if !live.open_requests.is_empty() {
        return Err(Rejection::Busy {
            reason: BusyReason::Request {},
        });
    }
    if matches!(live.turn, TurnState::Running { .. }) {
        return Err(Rejection::Busy {
            reason: BusyReason::Turn {},
        });
    }
    let mut items = crate::fork::copied(&crate::fork::timeline(shared, &session)?);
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
                title: live.title.clone().or_else(|| live.first_prompt.clone()),
            },
        },
    });
    Ok(HandOver {
        cwd,
        from,
        ask_approvals,
        items,
    })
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
