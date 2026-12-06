//! `ForkSession`: a new session that continues another's conversation
//! from one of its replies, leaving that session as it is.
//!
//! The fork is a session of the source's harness in its directory. Its
//! first run resumes the source's agent session forked at the reply
//! ([`HarnessDriver::fork_check`]), so the agent has the conversation up
//! to there and nothing after it; later runs resume the fork's own agent
//! session as any session's do. The source's agent session never becomes
//! the fork's (`provider_sessions`), so search and resumes keep it apart.
//!
//! The fork shows the conversation it continues: [`prepare`] copies the
//! source's timeline items up to the reply, under IDs of their own
//! ([`ItemId::forked`]), and a note naming the source, into
//! `session_forks`. Its projection starts with them ([`seed`]), so they
//! come back whenever it is projected afresh.
//!
//! [`HarnessDriver::fork_check`]: crate::harness::HarnessDriver::fork_check

use std::collections::HashSet;
use std::path::Path;

use chasm_model::{
    ActionId, Harness, Item, ItemBody, ItemId, ItemStatus, Notice, ScopeId, SessionId,
};
use chasm_protocol::Rejection;
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;

/// What a fork is made of, found before its transaction.
pub(crate) struct Fork {
    pub cwd: String,
    pub harness: Harness,
    pub ask_approvals: bool,
    /// The source's agent session the first run forks.
    pub provider: String,
    /// Where in it.
    pub resume_at: String,
    /// What the fork shows above its own timeline.
    pub items: Vec<Item>,
}

/// The fork of `source` at its item `at`, an assistant text it can
/// continue from.
pub(crate) fn prepare(shared: &Shared, source: SessionId, at: &ItemId) -> Result<Fork, Rejection> {
    let session = source.to_string();
    let cannot = |reason: String| Rejection::CannotFork { reason };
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
    if !Path::new(&cwd).is_dir() {
        return Err(cannot(format!("{cwd} is gone")));
    }
    let harness = crate::harness::session_harness(&shared.db(), &session)
        .map_err(|e| internal(e.to_string()))?;
    let driver = crate::harness::startable(harness).map_err(Rejection::from)?;
    let live = shared.engine().live(&session).map_err(internal)?;
    let items = timeline(shared, &session)?;
    let end = items
        .iter()
        .position(|item| item.id == *at)
        .ok_or(Rejection::NotFound {})?;
    let ItemBody::AssistantText {
        resume_at: Some(resume_at),
        ..
    } = &items[end].body
    else {
        return Err(cannot("the agent can't continue from that reply".into()));
    };
    if items[end].status != ItemStatus::Complete {
        return Err(cannot("the reply isn't complete".into()));
    }
    let provider = live
        .provider_session
        .clone()
        .ok_or_else(|| cannot("the agent never named its session".into()))?;
    driver
        .fork_check(shared, &session, &provider, resume_at)
        .map_err(cannot)?;
    let title = live.title.clone().or_else(|| live.first_prompt.clone());
    let mut seed = copied(&items[..=end]);
    seed.push(Item {
        id: ItemId::fork_note(),
        scope: ScopeId::Main {},
        parent: None,
        turn: None,
        status: ItemStatus::Complete,
        at_ms: crate::now_ms(),
        body: ItemBody::Notice {
            notice: Notice::Forked {
                from: source,
                title,
            },
        },
    });
    Ok(Fork {
        cwd,
        harness,
        ask_approvals,
        provider,
        resume_at: resume_at.clone(),
        items: seed,
    })
}

/// Every item of the session's timeline, in order.
pub(crate) fn timeline(shared: &Shared, session: &str) -> Result<Vec<Item>, Rejection> {
    let mut items = Vec::new();
    let mut after = None;
    loop {
        let page = shared
            .engine()
            .timeline(session, after, 1000)
            .map_err(|message| Rejection::Internal { message })?;
        let Some((last, _)) = page.last() else {
            return Ok(items);
        };
        after = Some(*last);
        items.extend(page.into_iter().map(|(_, item)| item));
    }
}

/// The items a fork shows of `items`: the conversation, without what
/// belonged to the source's runs alone (requests, notices, unrecognized
/// frames, unfinished items), under IDs of their own. They belong to no
/// turn of the fork, and none is a reply to fork again from or a prompt
/// chasm sent the fork.
fn copied(items: &[Item]) -> Vec<Item> {
    let mut kept: HashSet<ItemId> = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let shown = match &item.body {
            ItemBody::Request { .. } | ItemBody::Notice { .. } | ItemBody::Raw { .. } => false,
            _ => item.status != ItemStatus::Streaming && !item.subagent_runs(),
        };
        // A subagent's items go with its row.
        if !shown || item.parent.as_ref().is_some_and(|p| !kept.contains(p)) {
            continue;
        }
        kept.insert(item.id.clone());
        let mut item = item.clone();
        item.id = item.id.forked();
        item.parent = item.parent.as_ref().map(ItemId::forked);
        item.turn = None;
        match &mut item.body {
            ItemBody::AssistantText { resume_at, .. } => *resume_at = None,
            ItemBody::UserMessage { action, .. } => *action = None,
            // The whole output is in the source's runs, which the fork's
            // aren't; the fork shows the preview.
            ItemBody::ToolCall {
                result: Some(result),
                ..
            }
            | ItemBody::Subagent {
                result: Some(result),
                ..
            } => result.full = None,
            _ => {}
        }
        out.push(item);
    }
    out
}

/// Where a new session forking Claude session `native` continues from:
/// the main chain's last reply in its transcript that waits on no tool,
/// found where chasmd's own Claude keeps transcripts.
pub(crate) fn claude_tip(native: &str) -> Result<String, Rejection> {
    use std::io::BufRead;
    let cannot = |reason: String| Rejection::CannotFork { reason };
    let var = |key: &str| std::env::var(key).ok();
    let path =
        crate::claude_jsonl::config_dir(var("CLAUDE_CONFIG_DIR").as_ref(), var("HOME").as_ref())
            .and_then(|config| crate::claude_jsonl::find(&config, native))
            .ok_or_else(|| cannot(format!("Claude has no transcript of {native}")))?;
    let file = std::fs::File::open(&path)
        .map_err(|e| cannot(format!("cannot read {}: {e}", path.display())))?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::new();
    let mut tip = None;
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|e| cannot(format!("cannot read {}: {e}", path.display())))?;
        if read == 0 {
            break;
        }
        // A cheap look first: most entries aren't replies.
        if !line.windows(11).any(|w| w == br#""assistant""#) {
            continue;
        }
        let entry: serde_json::Value = serde_json::from_slice(&line).unwrap_or_default();
        let calls_tool = entry["message"]["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_use"));
        if entry["type"] == "assistant"
            && entry["isSidechain"] != true
            && !calls_tool
            && let Some(uuid) = entry["uuid"].as_str()
        {
            tip = Some(uuid.to_owned());
        }
    }
    tip.ok_or_else(|| cannot("the session has no reply to continue from".into()))
}

/// Records session `session` as a fork of Claude session `native` at
/// `tip` ([`claude_tip`]). It shows nothing of the conversation it
/// continues. Its transcript is found through `owner`, the chasm session
/// that ran `native`, else through `session`'s own runs.
pub(crate) fn record_tip(
    tx: &Connection,
    session: SessionId,
    owner: Option<SessionId>,
    native: &str,
    tip: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE sessions SET resume_from = ?1 WHERE session_id = ?2",
        params![native, session.to_string()],
    )?;
    tx.execute(
        "INSERT INTO session_forks (session_id, source_session, resume_at, items) \
         VALUES (?1, ?2, ?3, '[]')",
        params![
            session.to_string(),
            owner.unwrap_or(session).to_string(),
            tip
        ],
    )
    .map(drop)
}

/// Records `fork` as session `session`'s, made by `action` in `tx`.
pub(crate) fn record(
    tx: &Connection,
    session: SessionId,
    source: SessionId,
    fork: &Fork,
    action: ActionId,
) -> rusqlite::Result<()> {
    let items = serde_json::to_string(&fork.items).expect("items encode");
    tx.execute(
        "UPDATE sessions SET resume_from = ?1 WHERE session_id = ?2",
        params![fork.provider, session.to_string()],
    )?;
    // The source's model, mode and effort, chosen by the fork's action,
    // so its first run is given them as a choice made on it would be.
    tx.execute(
        "UPDATE sessions SET \
           model = src.model, model_action = iif(src.model IS NULL, NULL, ?3), \
           mode = src.mode, mode_action = iif(src.mode IS NULL, NULL, ?3), \
           effort = src.effort, effort_action = iif(src.effort IS NULL, NULL, ?3) \
         FROM (SELECT model, mode, effort FROM sessions WHERE session_id = ?2) AS src \
         WHERE session_id = ?1",
        params![session.to_string(), source.to_string(), action.to_string()],
    )?;
    tx.execute(
        "INSERT INTO session_forks (session_id, source_session, resume_at, items) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            session.to_string(),
            source.to_string(),
            fork.resume_at,
            items
        ],
    )
    .map(drop)
}

/// Where a forked session's agent session comes from, until the agent
/// names one of the fork's own.
pub(crate) struct Pending {
    /// The source's chasm session.
    pub source: String,
    /// The agent's position in it the fork continues from.
    pub resume_at: String,
}

/// `session`'s fork, if it is one.
pub(crate) fn pending(db: &Connection, session: &str) -> Result<Option<Pending>, String> {
    db.query_row(
        "SELECT source_session, resume_at FROM session_forks WHERE session_id = ?1",
        [session],
        |r| {
            Ok(Pending {
                source: r.get(0)?,
                resume_at: r.get(1)?,
            })
        },
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// The items a forked session's projection starts with; `None` for a
/// session that isn't a fork.
pub(crate) fn seed(db: &Connection, session: &str) -> Result<Option<Vec<Item>>, String> {
    let items: Option<String> = db
        .query_row(
            "SELECT items FROM session_forks WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    items
        .map(|items| serde_json::from_str(&items).map_err(|e| format!("bad fork items: {e}")))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fork starts with its source's model, mode and effort, chosen by
    /// the fork's action; a choice the source never made stays unmade.
    #[test]
    fn a_fork_keeps_its_sources_choices() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let [source, fork] = [(); 2].map(|()| {
            let id = SessionId(ulid::Ulid::generate());
            crate::command::insert_session(&db, id, "/", Harness::Claude, false, 0).unwrap();
            id
        });
        db.execute(
            "UPDATE sessions SET model = 'opus', model_action = 'a', mode = 'plan', \
             mode_action = 'b' WHERE session_id = ?1",
            [source.to_string()],
        )
        .unwrap();
        let made = Fork {
            cwd: "/".into(),
            harness: Harness::Claude,
            ask_approvals: false,
            provider: "p".into(),
            resume_at: "r".into(),
            items: Vec::new(),
        };
        let action = ActionId(ulid::Ulid::generate());
        record(&db, fork, source, &made, action).unwrap();
        let choices: [Option<String>; 6] = db
            .query_row(
                "SELECT model, model_action, mode, mode_action, effort, effort_action \
                 FROM sessions WHERE session_id = ?1",
                [fork.to_string()],
                |r| {
                    Ok([
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ])
                },
            )
            .unwrap();
        let action = Some(action.to_string());
        assert_eq!(
            choices,
            [
                Some("opus".into()),
                action.clone(),
                Some("plan".into()),
                action,
                None,
                None
            ]
        );
    }
}
