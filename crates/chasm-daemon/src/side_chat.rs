//! What a side chat starts from: a session beside its parent that answers
//! questions about the parent's work while the parent may still be
//! running.
//!
//! The side chat's agent continues the parent's conversation up to the
//! parent's newest finished reply ([`point`]): Claude and Codex fork the
//! parent's agent session at that reply, an idle Pi forks all of it, and
//! a busy Pi, or a parent whose reply can't be forked at, starts afresh
//! with the conversation carried in its first prompt, as a handover's is.
//! With no finished reply there is nothing to continue.
//!
//! Its first prompt also carries the side chat's framing and a digest of
//! what the parent did after that reply, the turn running included
//! ([`context`]). The text is made when the side chat starts and kept on
//! its `session_forks` row; [`crate::carry`] puts it ahead of the first
//! prompt's own in what the agent gets, and the timeline shows only the
//! question. Above the timeline is one [`Notice::SideChat`] ([`seed`]),
//! not the parent's conversation.

use std::path::Path;

use chasm_model::{
    ActionId, Harness, Item, ItemBody, ItemId, ItemStatus, Notice, ScopeId, SessionId, TurnId,
    TurnState,
};
use chasm_protocol::Rejection;
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;
use crate::carry::{self, Cause, Paste};
use crate::harness::ForkAt;

/// The longest framing and digest, in characters.
pub(crate) const MAX_CHARS: usize = 8_000;

const FRAMING: &str = "You are in a side chat beside the main session, which may still be \
running in this same checkout. Answer the user's questions here. Don't edit files or run \
commands that change anything unless the user asks you to.";
const HEADER: &str = "Main session activity since this side chat's starting point:";
const LEFT_OUT: &str = "- Earlier items left out.";

/// The longest said text a digest line keeps, in bytes.
const SAID_BYTES: usize = 1_000;

/// Where in its parent's conversation a side chat's agent starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Point {
    /// It forks the parent's agent session at the reply `items[reply]`,
    /// which ends at `at` there.
    Reply { reply: usize, at: String },
    /// It forks all of the parent's agent session, which ends with the
    /// parent's newest finished reply, `items[reply]`.
    Whole { reply: usize },
    /// It starts afresh, and its first prompt carries the conversation
    /// through the reply `items[reply]`.
    Afresh { reply: usize },
    /// The parent has no finished reply: it starts afresh with none.
    None,
}

impl Point {
    /// The parent's items after this point, which the digest covers.
    fn after<'a>(&self, items: &'a [Item]) -> &'a [Item] {
        match self {
            Point::Reply { reply, .. } | Point::Afresh { reply } => &items[reply + 1..],
            Point::Whole { .. } => &[],
            Point::None => items,
        }
    }

    /// The same point for an agent that can't fork the parent's session:
    /// it starts afresh, carried the conversation instead.
    fn afresh(self) -> Point {
        match self {
            Point::Reply { reply, .. } | Point::Whole { reply } => Point::Afresh { reply },
            point => point,
        }
    }
}

/// Where a side chat of a `harness` parent with `items` starts: at its
/// newest complete main-scope reply outside its `running` turn. Claude
/// and Codex fork at the newest such reply that says where it ends in
/// their session, the rest left to the digest. Pi is never forked while
/// `busy`, as its session file is being written; a parent with no
/// `provider` session has nothing to fork.
pub(crate) fn point(
    harness: Harness,
    items: &[Item],
    running: Option<TurnId>,
    busy: bool,
    provider: bool,
) -> Point {
    let finished = |item: &Item| {
        item.scope == ScopeId::Main {}
            && item.status == ItemStatus::Complete
            && running.is_none_or(|r| item.turn != Some(r))
            && matches!(item.body, ItemBody::AssistantText { .. })
    };
    let Some(reply) = items.iter().rposition(finished) else {
        return Point::None;
    };
    let anchored = || {
        let at = |item: &Item| match &item.body {
            ItemBody::AssistantText {
                resume_at: Some(at),
                ..
            } if finished(item) => Some(at.clone()),
            _ => None,
        };
        let (reply, at) = items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, item)| Some((i, at(item)?)))?;
        Some(Point::Reply { reply, at })
    };
    match harness {
        Harness::Claude | Harness::Codex if provider => {
            anchored().unwrap_or(Point::Afresh { reply })
        }
        Harness::Pi if provider && !busy => Point::Whole { reply },
        Harness::Claude | Harness::Codex | Harness::Pi | Harness::Agy => Point::Afresh { reply },
    }
}

/// The text a side chat's first prompt carries for a parent with `items`
/// starting at `point`, pasted texts read with `paste`: the conversation
/// it doesn't continue natively, then the framing and digest.
pub(crate) fn context(items: &[Item], point: &Point, paste: Paste) -> String {
    let digest = digest(point.after(items));
    let Point::Afresh { reply } = point else {
        return digest;
    };
    let budget = carry::MAX_BYTES.saturating_sub(digest.len() + 2);
    match carry::text(&items[..=*reply], budget, Cause::SideChat, paste) {
        Some(conversation) => format!("{conversation}\n\n{digest}"),
        None => digest,
    }
}

/// The framing, and a line for each of `items` worth one, oldest first
/// but the newest kept, within [`MAX_CHARS`]. A line is far shorter than
/// the cap, so the newest always fits.
fn digest(items: &[Item]) -> String {
    let lines: Vec<String> = items.iter().filter_map(line).collect();
    if lines.is_empty() {
        return FRAMING.to_owned();
    }
    let chars = |s: &str| s.chars().count();
    let mut room = MAX_CHARS - (chars(FRAMING) + 2 + chars(HEADER) + 1 + chars(LEFT_OUT));
    let mut kept: Vec<String> = Vec::new();
    for line in lines.iter().rev() {
        let cost = chars(line) + 1;
        if cost > room {
            break;
        }
        room -= cost;
        kept.push(line.clone());
    }
    let mut out = format!("{FRAMING}\n\n{HEADER}");
    if kept.len() < lines.len() {
        out.push('\n');
        out.push_str(LEFT_OUT);
    }
    for line in kept.iter().rev() {
        out.push('\n');
        out.push_str(line);
    }
    out
}

/// A digest's line for `item`, finished or not.
fn line(item: &Item) -> Option<String> {
    if item.scope != (ScopeId::Main {}) {
        return None;
    }
    let unfinished = match item.status {
        ItemStatus::Complete => "",
        ItemStatus::Streaming => " (still being written)",
        ItemStatus::Interrupted => " (cut off)",
    };
    match &item.body {
        ItemBody::UserMessage {
            text, attachments, ..
        } => {
            let text = carry::one_line(text, SAID_BYTES);
            match (text.is_empty(), attachments.len()) {
                (true, 0) => None,
                (_, 0) => Some(format!("- User: {text}")),
                (true, n) => Some(format!("- User: ({n} attachments)")),
                (false, n) => Some(format!("- User: {text} (+{n} attachments)")),
            }
        }
        ItemBody::AssistantText { text, .. } if !text.trim().is_empty() => Some(format!(
            "- Assistant: {}{unfinished}",
            carry::one_line(text, SAID_BYTES)
        )),
        ItemBody::ToolCall {
            name,
            input,
            result,
            ..
        } => {
            let name = carry::one_line(name, 100);
            let subject = carry::subject(input);
            let how = match result {
                Some(result) => carry::outcome(result.outcome),
                None if item.status == ItemStatus::Streaming => "running",
                None => "unfinished",
            };
            Some(match subject.is_empty() {
                true => format!("- Tool {name} ({how})"),
                false => format!("- Tool {name}: {subject} ({how})"),
            })
        }
        ItemBody::Subagent {
            description,
            result,
            ..
        } => {
            let how = match result {
                Some(result) => carry::outcome(result.outcome),
                None if item.status == ItemStatus::Streaming => "running",
                None => "unfinished",
            };
            Some(format!(
                "- Subagent: {} ({how})",
                carry::one_line(description, 120)
            ))
        }
        ItemBody::Plan { markdown } if !markdown.trim().is_empty() => Some(format!(
            "- Plan: {}{unfinished}",
            carry::one_line(markdown, SAID_BYTES)
        )),
        _ => None,
    }
}

/// The item above a side chat of `from`, titled `title`, starting at
/// `point`; `mid_turn` when `from`'s turn was running.
pub(crate) fn seed(from: SessionId, title: Option<String>, mid_turn: bool, point: &Point) -> Item {
    Item {
        id: ItemId::fork_note(),
        scope: ScopeId::Main {},
        parent: None,
        turn: None,
        status: ItemStatus::Complete,
        at_ms: crate::now_ms(),
        body: ItemBody::Notice {
            notice: Notice::SideChat {
                from,
                title,
                mid_turn,
                no_reply: *point == Point::None,
            },
        },
    }
}

/// What a side chat starts from, found before its transaction.
#[expect(dead_code, reason = "StartSideChat's action calls it")]
pub(crate) struct Start {
    /// The parent's directory, which the side chat shares.
    pub cwd: String,
    /// The parent's profile, whose harness directory holds the
    /// conversation the side chat continues.
    pub profile: crate::profile::Profile,
    pub harness: Harness,
    pub ask_approvals: bool,
    pub context: Context,
}

/// What a side chat's agent starts with, which [`record`] keeps.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Context {
    /// The parent's agent session the first run forks, if it forks one.
    pub provider: Option<String>,
    /// Where in it, as `session_forks.resume_at` holds it.
    pub resume_at: String,
    /// What the side chat shows above its own timeline.
    pub seed: Item,
    /// What its first prompt carries ahead of the question.
    pub text: String,
}

/// What a side chat of `parent` starts from, as the parent is now.
#[expect(dead_code, reason = "StartSideChat's action calls it")]
pub(crate) fn prepare(shared: &Shared, parent: SessionId) -> Result<Start, Rejection> {
    let session = parent.to_string();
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
    if !harness.caps().side_chats {
        return Err(Rejection::Unsupported {});
    }
    let profile = crate::profile::of_session_now(shared, &session).map_err(cannot)?;
    let driver = crate::harness::startable(harness, &profile).map_err(Rejection::from)?;
    // Read before the turn's state, so a turn that starts in between has
    // none of its items here to be taken as finished.
    let items = crate::fork::timeline(shared, &session)?;
    let live = shared.engine().live(&session).map_err(internal)?;
    // The agent session the parent's next run continues: none after a
    // rewind that starts it afresh, whatever its last run had.
    let provider = match crate::rewind::pending(&shared.db(), &session).map_err(internal)? {
        Some(crate::rewind::Continue::Fork { provider, .. }) => Some(provider),
        Some(crate::rewind::Continue::Afresh) => None,
        None => live.provider_session.clone(),
    };
    let running = match &live.turn {
        TurnState::Running { turn, .. } => Some(*turn),
        TurnState::Idle {} => None,
    };
    let mid_turn = running.is_some() || !live.open_requests.is_empty();
    let busy = mid_turn
        || crate::handover::waiting(&shared.db(), &session, &live)
            .map_err(|e| internal(e.to_string()))?;
    let mut point = point(harness, &items, running, busy, provider.is_some());
    // As `session_forks.resume_at` holds it.
    let fork_at = |point: &Point| match point {
        Point::Reply { at, .. } => Some(at.clone()),
        Point::Whole { .. } => Some(ForkAt::Whole.to_stored().to_owned()),
        Point::Afresh { .. } | Point::None => None,
    };
    // One the agent can't fork there carries the conversation instead.
    if let (Some(at), Some(native)) = (fork_at(&point), &provider)
        && let Err(e) = driver.fork_check(shared, &profile, &session, native, ForkAt::stored(&at))
    {
        eprintln!("chasmd: side chat of {session} starts afresh: {e}");
        point = point.afresh();
    }
    let resume_at = fork_at(&point);
    let provider = resume_at.as_ref().and(provider);
    let paste = |a: &chasm_model::Attachment| crate::attach::pasted(&shared.paths, a);
    let text = context(&items, &point, &paste);
    let title = crate::command::shown_title(&shared.db(), &session, &live);
    Ok(Start {
        cwd,
        profile,
        harness,
        ask_approvals,
        context: Context {
            provider,
            resume_at: resume_at.unwrap_or_default(),
            seed: seed(parent, title, mid_turn, &point),
            text,
        },
    })
}

/// Records `start` as side chat `session`'s of `parent`, made by `action`
/// in `tx`: the parent's choices, the agent session its first run forks,
/// its seed, and the text its first prompt carries.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "StartSideChat's action calls it")
)]
pub(crate) fn record(
    tx: &Connection,
    session: SessionId,
    parent: SessionId,
    start: &Context,
    action: ActionId,
) -> rusqlite::Result<()> {
    let items = serde_json::to_string(&[&start.seed]).expect("items encode");
    tx.execute(
        "UPDATE sessions SET resume_from = ?1 WHERE session_id = ?2",
        params![start.provider, session.to_string()],
    )?;
    crate::fork::copy_choices(tx, session, parent, action)?;
    tx.execute(
        "INSERT INTO session_forks (session_id, source_session, resume_at, items, \
         carry_action, carry_text) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            session.to_string(),
            parent.to_string(),
            start.resume_at,
            items,
            action.to_string(),
            start.text
        ],
    )
    .map(drop)
}

/// The action that started side chat `session`, if it is one.
pub(crate) fn origin(db: &Connection, session: &str) -> rusqlite::Result<Option<ActionId>> {
    let action: Option<String> = db
        .query_row(
            "SELECT carry_action FROM session_forks \
             WHERE session_id = ?1 AND carry_action IS NOT NULL",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    action
        .map(|a| {
            a.parse()
                .map_err(|_| rusqlite::Error::InvalidColumnName("carry_action".to_owned()))
        })
        .transpose()
}

/// The text side chat `session`, started by `action`, owes its first
/// prompt.
pub(crate) fn owed_text(
    db: &Connection,
    session: &str,
    action: ActionId,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT carry_text FROM session_forks WHERE session_id = ?1 AND carry_action = ?2",
        params![session, action.to_string()],
        |r| r.get(0),
    )
    .optional()
    .map(Option::flatten)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{Attachment, RunSeq, ToolKind, ToolOutcome, ToolResult};

    fn none(_: &Attachment) -> Option<String> {
        None
    }

    fn ids() -> (SessionId, SessionId) {
        let id = |s: &str| s.parse().unwrap();
        (
            id("01JEB6Q9X1Y2Z3A4B5C6D7E8C1"),
            id("01JEB6Q9X1Y2Z3A4B5C6D7E8P1"),
        )
    }

    fn turn(n: u32) -> TurnId {
        TurnId { run: RunSeq(1), n }
    }

    fn item(n: u32, t: u32, status: ItemStatus, body: ItemBody) -> Item {
        Item {
            id: ItemId::user(&format!("i{n}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn(t)),
            status,
            at_ms: 0,
            body,
        }
    }

    fn user(n: u32, t: u32, text: &str) -> Item {
        let body = ItemBody::UserMessage {
            text: text.to_owned(),
            action: None,
            attachments: Vec::new(),
            source: None,
        };
        item(n, t, ItemStatus::Complete, body)
    }

    fn reply(n: u32, t: u32, status: ItemStatus, text: &str, at: Option<&str>) -> Item {
        let body = ItemBody::AssistantText {
            text: text.to_owned(),
            resume_at: at.map(str::to_owned),
        };
        item(n, t, status, body)
    }

    fn bash(n: u32, t: u32, command: &str, done: bool) -> Item {
        let result = done.then(|| ToolResult {
            outcome: ToolOutcome::Success,
            preview: "output".into(),
            full: None,
            patch: Vec::new(),
            exit_code: None,
        });
        let body = ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            live_tail: None,
            result,
            ended_ms: None,
        };
        let status = match done {
            true => ItemStatus::Complete,
            false => ItemStatus::Streaming,
        };
        item(n, t, status, body)
    }

    /// A parent that finished turn 1 and is in turn 2, whose reply so far
    /// is complete but belongs to the turn still running.
    fn running_parent() -> Vec<Item> {
        vec![
            user(1, 1, "first question"),
            reply(2, 1, ItemStatus::Complete, "first answer", Some("a1")),
            user(3, 2, "second question"),
            reply(4, 2, ItemStatus::Complete, "looking now", Some("a2")),
            bash(5, 2, "cargo test", false),
            reply(6, 2, ItemStatus::Streaming, "half a tho", None),
        ]
    }

    /// Claude and Codex fork at the newest finished reply; one in the
    /// turn that runs isn't finished, however complete, and one that
    /// doesn't say where it ends leaves the fork at an older one.
    #[test]
    fn claude_and_codex_fork_at_the_newest_reply_outside_the_running_turn() {
        let mut midway = running_parent();
        midway.truncate(5);
        midway[3] = reply(4, 2, ItemStatus::Complete, "looking now", None);
        let at = point(Harness::Codex, &midway, None, false, true);
        let want = Point::Reply {
            reply: 1,
            at: "a1".into(),
        };
        assert_eq!(at, want);
        assert!(context(&midway, &at, &none).contains("- Assistant: looking now"));
        let items = running_parent();
        for harness in [Harness::Claude, Harness::Codex] {
            let at = point(harness, &items, Some(turn(2)), true, true);
            let want = Point::Reply {
                reply: 1,
                at: "a1".into(),
            };
            assert_eq!(at, want, "{harness:?}");
            let idle = point(harness, &items[..4], None, false, true);
            let want = Point::Reply {
                reply: 3,
                at: "a2".into(),
            };
            assert_eq!(idle, want, "{harness:?}");
        }
    }

    /// An idle Pi forks its whole session, a busy one nothing: it starts
    /// afresh, carried the conversation through the newest finished reply.
    #[test]
    fn pi_forks_whole_when_idle_and_starts_afresh_when_busy() {
        let items = running_parent();
        assert_eq!(
            point(Harness::Pi, &items[..4], None, false, true),
            Point::Whole { reply: 3 }
        );
        assert_eq!(
            point(Harness::Pi, &items, Some(turn(2)), true, true),
            Point::Afresh { reply: 1 }
        );
        // A prompt on its way makes it busy too.
        assert_eq!(
            point(Harness::Pi, &items[..4], None, true, true),
            Point::Afresh { reply: 3 }
        );
    }

    /// With no finished reply there is nothing to fork; nor with no agent
    /// session or no point to fork a reply at.
    #[test]
    fn no_finished_reply_or_nothing_to_fork_starts_afresh() {
        let items = running_parent();
        for harness in Harness::ALL {
            assert_eq!(
                point(harness, &items[2..], Some(turn(2)), true, true),
                Point::None,
                "{harness:?}"
            );
            assert_eq!(point(harness, &[], None, false, true), Point::None);
        }
        assert_eq!(
            point(Harness::Claude, &items[..2], None, false, false),
            Point::Afresh { reply: 1 }
        );
        let anchorless = [
            user(1, 1, "q"),
            reply(2, 1, ItemStatus::Complete, "a", None),
        ];
        assert_eq!(
            point(Harness::Codex, &anchorless, None, false, true),
            Point::Afresh { reply: 1 }
        );
        // An agent that can't fork there starts afresh from the same reply.
        let whole = Point::Whole { reply: 3 };
        assert_eq!(whole.afresh(), Point::Afresh { reply: 3 });
        let seed = seed(ids().1, None, true, &Point::None);
        let ItemBody::Notice {
            notice: Notice::SideChat {
                mid_turn, no_reply, ..
            },
        } = seed.body
        else {
            panic!("{seed:?}");
        };
        assert!(mid_turn && no_reply);
    }

    /// The digest covers what the parent did after the fork point, the
    /// running turn's unfinished items included, after the framing.
    #[test]
    fn the_digest_covers_the_running_turn_with_its_unfinished_items() {
        let items = running_parent();
        let at = point(Harness::Claude, &items, Some(turn(2)), true, true);
        let text = context(&items, &at, &none);
        assert_eq!(
            text,
            format!(
                "{FRAMING}\n\n{HEADER}\n- User: second question\n- Assistant: looking now\n\
                 - Tool Bash: cargo test (running)\n\
                 - Assistant: half a tho (still being written)"
            )
        );
        assert!(!text.contains("first"), "{text}");
        // Nothing after the fork point: the framing alone.
        let idle = point(Harness::Pi, &items[..4], None, false, true);
        assert_eq!(context(&items[..4], &idle, &none), FRAMING);
        // No finished reply: all of it.
        let fresh = context(&items[2..], &Point::None, &none);
        assert!(fresh.contains("- User: second question"), "{fresh}");
    }

    /// Over the cap, the newest lines are kept, oldest first, with a note
    /// that earlier ones were left out; a newest line too long alone is
    /// cut short.
    #[test]
    fn the_digest_keeps_the_newest_lines_within_the_cap() {
        let items: Vec<Item> = (0..200)
            .map(|n| user(n, 1, &format!("question {n} {}", "pad ".repeat(20))))
            .collect();
        let text = context(&items, &Point::None, &none);
        assert!(
            text.chars().count() <= MAX_CHARS,
            "{}",
            text.chars().count()
        );
        assert!(text.contains(&format!("{HEADER}\n{LEFT_OUT}\n- User: question ")));
        assert!(text.ends_with(&format!("question 199 {}", "pad ".repeat(19) + "pad")));
        assert!(!text.contains("question 0 "), "{text}");
        let first = |n: u32| text.find(&format!("question {n} ")).unwrap();
        assert!(first(150) < first(151) && first(151) < first(199));
    }

    /// Each kind of item is one short line; a subagent's own items are
    /// left out.
    #[test]
    fn digest_lines_are_one_short_line_each() {
        let mut inner = user(2, 1, "subagent's prompt");
        inner.scope = ScopeId::Agent {
            task: chasm_model::TaskId("t".into()),
        };
        let mut failed = bash(3, 1, "make", true);
        if let ItemBody::ToolCall {
            result: Some(r), ..
        } = &mut failed.body
        {
            r.outcome = ToolOutcome::Error;
        }
        let mut cut = bash(4, 1, "sleep 9", false);
        cut.status = ItemStatus::Interrupted;
        let long = reply(5, 1, ItemStatus::Interrupted, &"é".repeat(9_000), None);
        let pasted = item(
            6,
            1,
            ItemStatus::Complete,
            ItemBody::UserMessage {
                text: String::new(),
                action: None,
                attachments: vec![Attachment::Text {
                    blob: chasm_model::BlobId::try_from("b".repeat(64)).unwrap(),
                    bytes: 9,
                    lines: 1,
                }],
                source: None,
            },
        );
        let lines: Vec<String> = [inner, failed, cut, long, pasted]
            .iter()
            .filter_map(line)
            .collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], "- Tool Bash: make (failed)");
        assert_eq!(lines[1], "- Tool Bash: sleep 9 (unfinished)");
        assert!(lines[2].starts_with("- Assistant: éé"), "{}", lines[2]);
        assert!(lines[2].ends_with("[…] (cut off)"), "{}", lines[2]);
        assert!(lines[2].len() < SAID_BYTES + 50);
        assert_eq!(lines[3], "- User: (1 attachments)");
    }

    /// A busy Pi's side chat is carried the conversation through the
    /// newest finished reply, then the framing and the digest of the turn
    /// that runs.
    #[test]
    fn a_busy_pi_side_chat_carries_the_whole_conversation() {
        let items = running_parent();
        let at = point(Harness::Pi, &items, Some(turn(2)), true, true);
        let text = context(&items, &at, &none);
        let conversation = text.find("User: first question\n\nAssistant: first answer");
        let framing = text.find(FRAMING);
        let digest = text.find("- User: second question");
        assert!(text.starts_with("<earlier-conversation>\n"), "{text}");
        assert!(conversation < framing && framing < digest, "{text}");
        assert!(
            !text[..framing.unwrap()].contains("second question"),
            "{text}"
        );
    }

    /// The side chat is owed its text until a prompt carries it, and only
    /// the provider payload gets it: the prompt's own text is the
    /// question.
    #[test]
    fn the_text_is_owed_until_a_prompt_carries_it() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let (child, parent) = ids();
        for id in [child, parent] {
            db.execute(
                "INSERT INTO sessions (session_id, profile_id, cwd, harness, created_at) \
                 VALUES (?1, 'default', '/tmp', 'claude', 0)",
                [id.to_string()],
            )
            .unwrap();
        }
        let items = running_parent();
        let at = point(Harness::Claude, &items, Some(turn(2)), true, true);
        let start = Context {
            provider: Some("native".into()),
            resume_at: "a1".into(),
            seed: seed(parent, Some("Parent".into()), true, &at),
            text: context(&items, &at, &none),
        };
        let action: ActionId = "01JEB6Q9X1Y2Z3A4B5C6D7E8H5".parse().unwrap();
        record(&db, child, parent, &start, action).unwrap();
        let id = child.to_string();
        assert_eq!(
            crate::carry::owed(&db, &id).unwrap(),
            Some(crate::carry::Owed {
                action,
                cause: Cause::SideChat,
            })
        );
        assert_eq!(owed_text(&db, &id, action).unwrap(), Some(start.text));
        assert_eq!(crate::carry::owed(&db, &parent.to_string()).unwrap(), None);
        let seeded = crate::fork::seed(&db, &id).unwrap().unwrap();
        assert_eq!(seeded, [start.seed]);
        let pending = crate::fork::pending(&db, &id).unwrap().unwrap();
        assert_eq!(pending.resume_at, "a1");
        // The question goes out with the text ahead of it.
        let carrier = "01JEB6Q9X1Y2Z3A4B5C6D7E8H6";
        crate::outbox::enqueue_action(
            &db,
            crate::outbox::Intent {
                id: "i",
                session: &id,
                run: "1",
                kind: "user",
                payload: b"{}",
                action: Some(carrier.parse().unwrap()),
            },
            0,
        )
        .unwrap();
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, run, intent_id, \
             queued_at, catch_up) VALUES (?1, ?2, 'what is it doing?', 'queue', \
             'dispatched', '1', 'i', 0, ?3)",
            params![carrier, id, action.to_string()],
        )
        .unwrap();
        assert_eq!(crate::carry::owed(&db, &id).unwrap(), None);
        db.execute("UPDATE outbox SET status = 'failed'", [])
            .unwrap();
        assert!(crate::carry::owed(&db, &id).unwrap().is_some());
    }

    /// A side chat that starts afresh has its seed but forks nothing.
    #[test]
    fn a_side_chat_started_afresh_forks_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let (child, parent) = ids();
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, harness, created_at) \
             VALUES (?1, 'default', '/tmp', 'pi', 0)",
            [child.to_string()],
        )
        .unwrap();
        let start = Context {
            provider: None,
            resume_at: String::new(),
            seed: seed(parent, None, false, &Point::None),
            text: FRAMING.into(),
        };
        let action = "01JEB6Q9X1Y2Z3A4B5C6D7E8H7".parse().unwrap();
        record(&db, child, parent, &start, action).unwrap();
        let id = child.to_string();
        assert!(crate::fork::pending(&db, &id).unwrap().is_none());
        assert!(crate::fork::seed(&db, &id).unwrap().is_some());
        assert!(crate::carry::owed(&db, &id).unwrap().is_some());
    }
}
