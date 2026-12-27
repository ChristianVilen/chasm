//! `ForkSession`: a new session that continues another's conversation
//! from one of its replies or as a whole, leaving that session as it is.
//!
//! The fork is a session of the source's harness in its directory. Its
//! first run forks the source's agent session ([`HarnessDriver::fork_check`]).
//! At a reply it continues through that reply; a native whole-session fork
//! continues the provider's conversation as of the first run. Later runs
//! resume the fork's own agent session. The source's agent session never becomes
//! the fork's (`provider_sessions`), so search and resumes keep it apart.
//!
//! The fork shows the conversation it continues: [`prepare`] copies the
//! source's timeline items through the requested point, under IDs of their own
//! ([`ItemId::forked`]), and a note naming the source, into
//! `session_forks`. Its projection starts with them ([`seed`]), so they
//! come back whenever it is projected afresh.
//!
//! History's Fork makes a session that continues a past session of any
//! harness that forks ([`HarnessDriver::fork_check`]): a Claude session
//! from its last reply that waits on no tool ([`claude_tip`]), another
//! whole. It shows nothing of the conversation it continues
//! ([`record_tip`]).
//!
//! A fork starts with its source's model, mode and effort, chosen by the
//! action that made it; a past Claude session chasm never ran gives the
//! model and mode its transcript last names.
//!
//! [`HarnessDriver::fork_check`]: crate::harness::HarnessDriver::fork_check

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use chasm_model::{
    ActionId, AgentMode, Harness, Item, ItemBody, ItemId, ItemStatus, Notice, ScopeId, SessionId,
    TurnState,
};
use chasm_protocol::Rejection;
use memchr::memmem;
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;
use crate::harness::ForkAt;

/// What a fork is made of, found before its transaction.
pub(crate) struct Fork {
    pub cwd: String,
    /// The source's profile, whose harness directory holds the
    /// conversation the fork continues.
    pub profile: crate::profile::Profile,
    pub harness: Harness,
    pub ask_approvals: bool,
    /// The source's agent session the first run forks.
    pub provider: String,
    /// Where in it.
    pub resume_at: String,
    /// What the fork shows above its own timeline.
    pub items: Vec<Item>,
}

/// The fork of `source` through a reply, or of its whole conversation.
pub(crate) fn prepare(
    shared: &Shared,
    source: SessionId,
    at: Option<&ItemId>,
) -> Result<Fork, Rejection> {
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
    let profile = crate::profile::of_session_now(shared, &session).map_err(cannot)?;
    let driver = crate::harness::startable(harness, &profile).map_err(Rejection::from)?;
    let live = shared.engine().live(&session).map_err(internal)?;
    if at.is_none() && matches!(live.turn, TurnState::Running { .. }) {
        return Err(cannot("available when the agent is idle".into()));
    }
    let items = timeline(shared, &session)?;
    let (point, shown) = match at {
        Some(at) => {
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
            (ForkAt::Reply(resume_at), &items[..=end])
        }
        None => (ForkAt::Whole, items.as_slice()),
    };
    let provider = live
        .provider_session
        .clone()
        .ok_or_else(|| cannot("the agent never named its session".into()))?;
    driver
        .fork_check(shared, &profile, &session, &provider, point)
        .map_err(cannot)?;
    let title = crate::command::shown_title(&shared.db(), &session, &live);
    let mut seed = copied(shown, Some(source));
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
        profile,
        harness,
        ask_approvals,
        provider,
        resume_at: point.to_stored().to_owned(),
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

/// The items a fork shows of `items`: the conversation, answered
/// questions included, without what belonged to the source's runs alone
/// (other requests, notices, unrecognized frames, unfinished items),
/// under IDs of their own. They belong to no
/// turn of the fork, and none is a reply to fork again from or a prompt
/// chasm sent the fork. The images they show stay those of session `from`,
/// if they are of one.
pub(crate) fn copied(items: &[Item], from: Option<SessionId>) -> Vec<Item> {
    let mut kept: HashSet<ItemId> = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let shown = match &item.body {
            ItemBody::Request {
                req: chasm_model::Request::Question { .. },
                resolution: Some(chasm_model::Resolution::Answered { .. }),
                ..
            } => true,
            ItemBody::Request { .. }
            | ItemBody::Notice { .. }
            | ItemBody::Raw { .. }
            | ItemBody::TurnDiff { .. } => false,
            _ => item.status != ItemStatus::Streaming && !item.subagent_runs(),
        };
        // A subagent's items go with its row.
        if !shown || item.parent.as_ref().is_some_and(|p| !kept.contains(p)) {
            continue;
        }
        kept.insert(item.id.clone());
        let mut item = item.clone();
        if let Some(from) = from {
            crate::images::owned_by(&mut item, from);
        }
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
    // A subagent and its report name each other where the fork shows
    // both, whichever comes first.
    let copy = |id: &mut Option<ItemId>| {
        *id = (id.take())
            .filter(|id| kept.contains(id))
            .map(|id| id.forked());
    };
    for item in &mut out {
        match &mut item.body {
            ItemBody::Subagent { agent, .. } => copy(&mut agent.report),
            ItemBody::SubagentReport { launch, .. } => copy(launch),
            _ => {}
        }
    }
    out
}

/// Where History's Fork continues a past session, and the choices it
/// carries when chasm never ran it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Past {
    /// As `session_forks.resume_at` holds it ([`ForkAt::stored`]).
    ///
    /// [`ForkAt::stored`]: crate::harness::ForkAt::stored
    pub resume_at: String,
    /// The model its transcript last names, as a choice of its harness.
    pub model: Option<String>,
    pub mode: Option<AgentMode>,
}

impl Past {
    /// All of the session, carrying no choices.
    pub fn whole() -> Self {
        Self {
            resume_at: crate::harness::ForkAt::Whole.to_stored().to_owned(),
            ..Self::default()
        }
    }
}

/// Where a new session forking Claude session `native` continues from:
/// the main chain's last reply in its transcript that waits on no tool,
/// found where the chasm session running it last kept it, where chasmd's
/// own Claude keeps transcripts ([`crate::claude_jsonl::locate`]), or in
/// the other directories History lists Claude sessions of; and the model
/// and permission mode the transcript last names.
pub(crate) fn claude_tip(
    shared: &Shared,
    native: &str,
    profile: &crate::profile::Profile,
) -> Result<Past, Rejection> {
    let cannot = |reason: String| Rejection::CannotFork { reason };
    let path = claude_transcript(shared, native, profile)
        .map_err(cannot)?
        .ok_or_else(|| cannot(format!("Claude has no transcript of {native}")))?;
    let file = std::fs::File::open(&path)
        .map_err(|e| cannot(format!("cannot read {}: {e}", path.display())))?;
    read_tip(std::io::BufReader::new(file))
        .map_err(|e| cannot(format!("cannot read {}: {e}", path.display())))?
        .ok_or_else(|| cannot("the session has no reply to continue from".into()))
}

/// Where Claude keeps the transcript of its session `native`, for a
/// session of `profile`: where the chasm session running it last kept it,
/// where chasmd's own Claude keeps transcripts
/// ([`crate::claude_jsonl::locate`]), or, without profiles, in the other
/// directories History lists Claude sessions of. `None` if there is none.
pub(crate) fn claude_transcript(
    shared: &Shared,
    native: &str,
    profile: &crate::profile::Profile,
) -> Result<Option<std::path::PathBuf>, String> {
    let session: Option<String> = shared
        .db()
        .query_row(
            "SELECT session_id FROM provider_sessions WHERE provider_session_id = ?1",
            [native],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("cannot read the provider sessions: {e}"))?;
    let source = shared.engine().source().clone();
    let own = profile.claude_dir();
    let located = crate::claude_jsonl::locate(source.as_ref(), session.as_deref(), native, &own)
        .map_err(|e| format!("cannot look for the transcript of {native}: {e}"))?;
    // Else, without profiles, where History found it: a session's profile
    // can open only what its own Claude keeps.
    Ok(located.or_else(|| {
        if profile.is_configured() {
            return None;
        }
        let roots = crate::claude_jsonl::history_roots(&shared.db(), &shared.settings.config());
        (roots.iter()).find_map(|root| crate::claude_jsonl::find(root, native))
    }))
}

/// [`claude_tip`] of the transcript `reader` reads; `None` if it has no
/// reply to continue from.
fn read_tip(mut reader: impl std::io::BufRead) -> std::io::Result<Option<Past>> {
    static ASSISTANT: LazyLock<memmem::Finder<'static>> =
        LazyLock::new(|| memmem::Finder::new(br#""assistant""#));
    static PERMISSION_MODE: LazyLock<memmem::Finder<'static>> =
        LazyLock::new(|| memmem::Finder::new(br#""permissionMode""#));
    let mut line = Vec::new();
    // The choices in force so far, and the tip with those at it.
    let mut now = Past::default();
    let mut tip = None;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        // A cheap look first: most entries are neither.
        if ASSISTANT.find(&line).is_none() && PERMISSION_MODE.find(&line).is_none() {
            continue;
        }
        let entry: serde_json::Value = serde_json::from_slice(&line).unwrap_or_default();
        if entry["isSidechain"] == true {
            continue;
        }
        if let Some(mode) = entry["permissionMode"].as_str() {
            // A transcript cannot grant Auto or Bypass to a new session.
            now.mode = AgentMode::parse(mode)
                .filter(|m| !matches!(m, AgentMode::Auto | AgentMode::Bypass));
        }
        if entry["type"] != "assistant" {
            continue;
        }
        // A model reached through a cloud provider or gateway is the
        // agent's to keep: an alias for it could resolve elsewhere.
        if let Some(choice) = entry["message"]["model"]
            .as_str()
            .filter(|m| chasm_model::canonical_model_id(m) == *m)
            .and_then(chasm_model::claude_alias)
        {
            now.model = Some(choice);
        }
        let calls_tool = entry["message"]["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_use"));
        if !calls_tool && let Some(uuid) = entry["uuid"].as_str().filter(|u| !u.is_empty()) {
            tip = Some(Past {
                resume_at: uuid.to_owned(),
                ..now.clone()
            });
        }
    }
    Ok(tip)
}

/// Records session `session`, made by `action`, as History's fork of
/// `native` at `past` ([`claude_tip`], [`Past::whole`]). Its transcript is
/// found through `owner`, the chasm session that ran `native`, else
/// through `session`'s own runs; it takes `owner`'s choices and whether it
/// asks for approvals, else `past`'s choices.
pub(crate) fn record_tip(
    tx: &Connection,
    session: SessionId,
    owner: Option<SessionId>,
    native: &str,
    past: &Past,
    action: ActionId,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE sessions SET resume_from = ?1 WHERE session_id = ?2",
        params![native, session.to_string()],
    )?;
    match owner {
        Some(owner) => {
            copy_choices(tx, session, owner, action)?;
            tx.execute(
                "UPDATE sessions SET ask_approvals = \
                   (SELECT ask_approvals FROM sessions WHERE session_id = ?2) \
                 WHERE session_id = ?1",
                params![session.to_string(), owner.to_string()],
            )?;
        }
        None => {
            tx.execute(
                "UPDATE sessions SET \
                   model = ?2, model_action = iif(?2 IS NULL, NULL, ?4), \
                   mode = ?3, mode_action = iif(?3 IS NULL, NULL, ?4) \
                 WHERE session_id = ?1",
                params![
                    session.to_string(),
                    past.model,
                    past.mode.map(AgentMode::as_str),
                    action.to_string()
                ],
            )?;
        }
    }
    tx.execute(
        "INSERT INTO session_forks (session_id, source_session, resume_at, items) \
         VALUES (?1, ?2, ?3, '[]')",
        params![
            session.to_string(),
            owner.unwrap_or(session).to_string(),
            past.resume_at
        ],
    )
    .map(drop)
}

/// Gives session `session` the model, mode and effort of `source`,
/// chosen by `action`, so its first run is given them as a choice made
/// on it would be; a choice `source` never made stays unmade.
pub(crate) fn copy_choices(
    tx: &Connection,
    session: SessionId,
    source: SessionId,
    action: ActionId,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE sessions SET \
           model = src.model, model_action = iif(src.model IS NULL, NULL, ?3), \
           mode = src.mode, mode_action = iif(src.mode IS NULL, NULL, ?3), \
           effort = src.effort, effort_action = iif(src.effort IS NULL, NULL, ?3) \
         FROM (SELECT model, nullif(mode, 'auto') AS mode, effort FROM sessions WHERE session_id = ?2) AS src \
         WHERE session_id = ?1",
        params![session.to_string(), source.to_string(), action.to_string()],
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
    copy_choices(tx, session, source, action)?;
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

/// `session`'s fork, if it is one. A side chat that started afresh has a
/// `session_forks` row for its seed but no agent session to resume
/// (`resume_from`), so it forks nothing.
pub(crate) fn pending(db: &Connection, session: &str) -> Result<Option<Pending>, String> {
    db.query_row(
        "SELECT f.source_session, f.resume_at FROM session_forks f \
         JOIN sessions s ON s.session_id = f.session_id \
         WHERE f.session_id = ?1 AND s.resume_from IS NOT NULL",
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

/// The items a forked, handed over or imported session's projection starts
/// with ([`crate::handover`], [`crate::import`]); `None` for any other.
pub(crate) fn seed(db: &Connection, session: &str) -> Result<Option<Vec<Item>>, String> {
    let items: Option<String> = db
        .query_row(
            "SELECT items FROM session_forks WHERE session_id = ?1 \
             UNION ALL SELECT items FROM session_handovers WHERE session_id = ?1 \
             UNION ALL SELECT items FROM session_imports WHERE session_id = ?1",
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

    /// A fork's copy of a subagent and its report name each other's
    /// copies; a report whose launch item isn't copied names none.
    #[test]
    fn a_copied_subagent_and_its_report_name_each_other() {
        use chasm_model::{
            AgentInfo, RunSeq, ScopeId, SubagentOutcome, SubagentStats, TaskId, ToolOutcome,
            ToolResult,
        };
        let item = |id: ItemId, body| Item {
            id,
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 0,
            body,
        };
        let launch = ItemId::tool(RunSeq(1), "toolu_a");
        let report = |task: &str, launch: Option<&ItemId>| {
            let task = TaskId(task.into());
            item(
                ItemId::subagent_report(RunSeq(1), &task),
                ItemBody::SubagentReport {
                    task,
                    launch: launch.cloned(),
                    title: "explore".into(),
                    model: None,
                    agent_type: None,
                    outcome: SubagentOutcome::Finished,
                    text: Some("done".into()),
                    stats: SubagentStats::default(),
                    output_file: None,
                },
            )
        };
        let first = report("a1", Some(&launch));
        let orphan = report("b1", Some(&ItemId::tool(RunSeq(1), "toolu_gone")));
        let subagent = item(
            launch.clone(),
            ItemBody::Subagent {
                task: Some(TaskId("a1".into())),
                description: "explore".into(),
                prompt: "go".into(),
                result: Some(ToolResult {
                    outcome: ToolOutcome::Success,
                    preview: String::new(),
                    full: None,
                    exit_code: None,
                    patch: Vec::new(),
                    images: Vec::new(),
                }),
                ended_ms: Some(9),
                agent: AgentInfo {
                    report: Some(first.id.clone()),
                    ..AgentInfo::default()
                },
            },
        );
        // A fork that ends before the report shows the subagent
        // without it.
        let copies = copied(std::slice::from_ref(&subagent), None);
        assert!(matches!(
            &copies[..],
            [Item { body: ItemBody::Subagent { agent, .. }, .. }] if agent.report.is_none()
        ));
        // A report that came before its launch item names it too.
        let copies = copied(&[first.clone(), subagent.clone()], None);
        assert!(matches!(
            &copies[..],
            [Item { body: ItemBody::SubagentReport { launch: Some(l), .. }, .. }, sub]
                if *l == sub.id
        ));

        let copies = copied(&[subagent, first.clone(), orphan], None);
        let [subagent, report, orphan] = &copies[..] else {
            panic!("{copies:#?}");
        };
        assert_eq!(report.id, first.id.forked());
        assert!(matches!(
            &subagent.body,
            ItemBody::Subagent { agent, .. } if agent.report.as_ref() == Some(&report.id)
        ));
        assert!(matches!(
            &report.body,
            ItemBody::SubagentReport { launch: Some(l), .. } if *l == subagent.id
        ));
        assert!(matches!(
            orphan.body,
            ItemBody::SubagentReport { launch: None, .. }
        ));
    }

    /// The tip is the last reply of the main chain that calls no tool,
    /// with the model and permission mode last named before it.
    #[test]
    fn a_claude_transcript_tips_at_its_last_reply_waiting_on_no_tool() {
        let lines = [
            r#"{"type":"user","permissionMode":"plan","message":{"content":"go"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"ok"}]}}"#,
            r#"{"type":"assistant","uuid":"side","isSidechain":true,"message":{"model":"claude-haiku-5-5","content":[]}}"#,
            r#"{"type":"user","isSidechain":true,"permissionMode":"acceptEdits","message":{"content":"sub"}}"#,
            r#"{"type":"user","permissionMode":"bypassPermissions","message":{"content":"more"}}"#,
            r#"{"type":"assistant","uuid":"","message":{"content":[]}}"#,
            r#"{"type":"assistant","uuid":"a2","message":{"model":"claude-sonnet-5-5","content":[{"type":"tool_use","name":"Bash"}]}}"#,
        ];
        let tip = read_tip(lines.join("\n").as_bytes()).unwrap().unwrap();
        assert_eq!(
            tip,
            Past {
                resume_at: "a1".into(),
                model: Some("opus".into()),
                mode: Some(AgentMode::Plan),
            }
        );
        assert_eq!(read_tip(lines[0].as_bytes()).unwrap(), None);
        let auto = lines.join("\n").replace("\"plan\"", "\"auto\"");
        assert_eq!(read_tip(auto.as_bytes()).unwrap().unwrap().mode, None);
        // A model reached through a gateway stays the agent's.
        let gateway = r#"{"type":"assistant","uuid":"g","message":{"model":"anthropic.claude-opus-5-5","content":[]}}"#;
        assert_eq!(read_tip(gateway.as_bytes()).unwrap().unwrap().model, None);
    }

    /// History's fork of a session chasm ran takes that session's choices;
    /// of one it never ran, those its transcript names.
    #[test]
    fn a_history_fork_takes_its_owners_choices_else_the_transcripts() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let [owner, a, b] = [(); 3].map(|()| {
            let id = SessionId(ulid::Ulid::generate());
            crate::command::insert_session(&db, id, "default", "/", Harness::Pi, false, 0).unwrap();
            id
        });
        db.execute(
            "UPDATE sessions SET model = 'm', model_action = 'x', effort = 'high', \
             effort_action = 'y' WHERE session_id = ?1",
            [owner.to_string()],
        )
        .unwrap();
        let action = ActionId(ulid::Ulid::generate());
        let past = Past {
            model: Some("opus".into()),
            mode: Some(AgentMode::Plan),
            ..Past::whole()
        };
        record_tip(&db, a, Some(owner), "n", &past, action).unwrap();
        record_tip(&db, b, None, "n", &past, action).unwrap();
        let choices = |s: SessionId| -> [Option<String>; 3] {
            db.query_row(
                "SELECT model, mode, effort FROM sessions WHERE session_id = ?1",
                [s.to_string()],
                |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]),
            )
            .unwrap()
        };
        assert_eq!(choices(a), [Some("m".into()), None, Some("high".into())]);
        assert_eq!(choices(b), [Some("opus".into()), Some("plan".into()), None]);
        let at: String = db
            .query_row(
                "SELECT resume_at FROM session_forks WHERE session_id = ?1",
                [b.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            crate::harness::ForkAt::stored(&at),
            crate::harness::ForkAt::Whole
        );
    }

    /// A fork starts with its source's model, mode and effort, chosen by
    /// the fork's action; a choice the source never made stays unmade.
    #[test]
    fn a_fork_keeps_its_sources_choices() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let [source, fork] = [(); 2].map(|()| {
            let id = SessionId(ulid::Ulid::generate());
            crate::command::insert_session(&db, id, "default", "/", Harness::Claude, false, 0)
                .unwrap();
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
            profile: crate::profile::Profile::implicit(),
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
