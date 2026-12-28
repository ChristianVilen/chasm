//! What a side chat starts from: a session beside its parent that answers
//! questions about the parent's work while the parent may still be
//! running.
//!
//! The side chat's agent continues the parent's conversation up to the
//! parent's newest finished reply ([`point`]): Claude and Codex fork the
//! parent's agent session at that reply, and agy forks the whole of an
//! idle parent's. Pi, a running agy parent, or a parent whose reply can't
//! be forked at starts afresh with the conversation carried in its first
//! prompt, as a handover's is.
//! With no finished reply there is nothing to continue. A side chat whose
//! fork fails before its agent starts a turn is resumed once, afresh
//! ([`retry_first`]).
//!
//! Its first prompt also carries the side chat's framing and a digest of
//! what the parent did after that reply, the turn running included
//! ([`context`]). The text is kept on the side chat's `session_forks` row;
//! [`crate::carry`] puts it ahead of the first prompt's own in what the
//! agent gets, and the timeline shows only the question. Above the
//! timeline is one [`Notice::SideChat`] ([`seed`]), not the parent's
//! conversation.
//!
//! Where it starts and that text are made as the first prompt is sent:
//! with the question a side chat starts with ([`prepare`]), else with the
//! first `Send` or goal ([`begin`]). A side chat waiting for one
//! ([`waits_for`]) has only its seed, however long the parent works on.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chasm_model::{
    ActionId, Attachment, Harness, Item, ItemBody, ItemId, ItemStatus, Notice, PaneId, ScopeId,
    SessionId, TurnId, TurnState, WindowId,
};
use chasm_protocol::layout::Binding;
use chasm_protocol::{Action, Created, Rejection, SessionRole, WorktreeRef};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;
use crate::carry::{self, Cause, Paste};
use crate::harness::ForkAt;
use crate::publish::global::GlobalMsg;
use crate::stop::Requested;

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
    /// It forks all of the parent's agent session, whose newest finished
    /// reply is `items[reply]` and whose turn isn't running.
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
            // The agent has it all.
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
/// their session, the rest left to the digest. agy, which forks only a
/// whole session, forks one whose turn isn't `running`: a running one's
/// fork would hold the turn so far. Pi, which can't fork at a reply, a
/// running agy parent and a parent with no `provider` session start
/// afresh.
pub(crate) fn point(
    harness: Harness,
    items: &[Item],
    running: Option<TurnId>,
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
        Harness::Agy | Harness::OpenCode if provider && running.is_none() => Point::Whole { reply },
        Harness::Claude | Harness::Codex | Harness::Pi | Harness::Agy | Harness::OpenCode => {
            Point::Afresh { reply }
        }
    }
}

/// The text a side chat's first prompt carries for a parent with `items`
/// starting at `point`, pasted texts read with `paste`: the conversation
/// it doesn't continue natively, then the framing and digest. At most
/// `budget` bytes, the digest trimmed to fit and the conversation given
/// what it leaves; `None` when not even the framing fits.
pub(crate) fn context(
    items: &[Item],
    point: &Point,
    paste: Paste,
    budget: usize,
) -> Option<String> {
    let digest = digest(point.after(items), budget)?;
    let Point::Afresh { reply } = point else {
        return Some(digest);
    };
    let room = budget.saturating_sub(digest.len() + 2);
    Some(
        match carry::text(&items[..=*reply], room, Cause::SideChat, paste) {
            Some(conversation) => format!("{conversation}\n\n{digest}"),
            None => digest,
        },
    )
}

/// The framing, and a line for each of `items` worth one, oldest first
/// but the newest kept, within [`MAX_CHARS`] and `max_bytes`; `None` when
/// the framing alone is over `max_bytes`. The newest line is dropped
/// with the rest when it doesn't fit.
fn digest(items: &[Item], max_bytes: usize) -> Option<String> {
    if FRAMING.len() > max_bytes {
        return None;
    }
    let lines: Vec<String> = items.iter().filter_map(line).collect();
    let chars = |s: &str| s.chars().count();
    let fixed = [FRAMING, "\n\n", HEADER, "\n", LEFT_OUT];
    let fixed_chars: usize = fixed.iter().map(|s| chars(s)).sum();
    let fixed_bytes: usize = fixed.iter().map(|s| s.len()).sum();
    let mut room_chars = MAX_CHARS - fixed_chars;
    let mut room_bytes = max_bytes.saturating_sub(fixed_bytes);
    let mut kept: Vec<String> = Vec::new();
    // Over the bytes, no line is kept.
    if max_bytes >= fixed_bytes {
        for line in lines.iter().rev() {
            let (cost_chars, cost_bytes) = (chars(line) + 1, line.len() + 1);
            if cost_chars > room_chars || cost_bytes > room_bytes {
                break;
            }
            room_chars -= cost_chars;
            room_bytes -= cost_bytes;
            kept.push(line.clone());
        }
    }
    if kept.is_empty() {
        return Some(FRAMING.to_owned());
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
    Some(out)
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
            agent,
            ..
        } => {
            let how = match result {
                Some(result) => carry::outcome(result.outcome),
                None if item.subagent_runs() && agent.background => "running in the background",
                None if item.subagent_runs() => "running",
                None => "unfinished",
            };
            Some(format!(
                "- Subagent: {} ({how})",
                carry::one_line(description, 120)
            ))
        }
        ItemBody::SubagentReport {
            title,
            outcome,
            text,
            ..
        } => {
            let how = carry::outcome(outcome.tool_outcome());
            let mut line = match carry::one_line(title, 120) {
                title if title.is_empty() => format!("- Subagent report ({how})"),
                title => format!("- Subagent report: {title} ({how})"),
            };
            if let Some(text) = text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                line.push_str(": ");
                line.push_str(&carry::one_line(text, SAID_BYTES));
            }
            Some(line)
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
    /// What its first prompt carries ahead of the question; `None` while
    /// it waits for one.
    pub text: Option<String>,
}

/// What a side chat of `parent` starts from, as the parent is now, to
/// be asked `question`, or to wait for its first prompt. `placeable` is
/// whether the parent belongs to a worktree to place the side chat in.
pub(crate) fn prepare(
    shared: &Shared,
    parent: SessionId,
    question: Option<&str>,
    placeable: bool,
) -> Result<Start, Rejection> {
    let session = parent.to_string();
    let cannot = |reason: String| Rejection::CannotFork { reason };
    let internal = |message: String| Rejection::Internal { message };
    let row: Option<(String, bool, bool)> = shared
        .db()
        .query_row(
            "SELECT cwd, ask_approvals, side_chat_of IS NOT NULL FROM sessions \
             WHERE session_id = ?1",
            [&session],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?;
    let (cwd, ask_approvals, nested) = row.ok_or(Rejection::NotFound {})?;
    // No side chat of a side chat.
    if nested {
        return Err(Rejection::Unsupported {});
    }
    if !placeable {
        return Err(Rejection::NotPlaceable {});
    }
    if !Path::new(&cwd).is_dir() {
        return Err(cannot(format!("{cwd} is gone")));
    }
    let harness = crate::harness::session_harness(&shared.db(), &session)
        .map_err(|e| internal(e.to_string()))?;
    if !harness.caps().side_chats {
        return Err(Rejection::Unsupported {});
    }
    let profile = crate::profile::of_session_now(shared, &session).map_err(cannot)?;
    crate::harness::startable(harness, &profile).map_err(Rejection::from)?;
    let budget = question.map(|q| crate::scheduler::carry_budget(0, q));
    let context = continued(shared, parent, harness, &profile, budget)?;
    Ok(Start {
        cwd,
        profile,
        harness,
        ask_approvals,
        context,
    })
}

/// The parent of side chat `session` while it waits for its first prompt;
/// `None` for any other session.
pub(crate) fn waits_for(db: &Connection, session: &str) -> rusqlite::Result<Option<SessionId>> {
    let parent: Option<String> = db
        .query_row(
            "SELECT side_chat_of FROM sessions WHERE session_id = ?1 \
             AND side_chat_of IS NOT NULL AND current_run IS NULL \
             AND NOT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1) \
             AND EXISTS (SELECT 1 FROM session_forks WHERE session_id = ?1)",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    Ok(parent.and_then(|p| p.parse().ok()))
}

/// What side chat `session` starts from, as its parent is now, when `text`
/// with `attachments` is its first prompt; `None` for a session that isn't
/// a side chat waiting for one.
pub(crate) fn begin(
    shared: &Shared,
    session: SessionId,
    text: &str,
    attachments: &[Attachment],
) -> Result<Option<Context>, Rejection> {
    let id = session.to_string();
    let internal = |e: rusqlite::Error| Rejection::Internal {
        message: e.to_string(),
    };
    let Some(parent) = waits_for(&shared.db(), &id).map_err(internal)? else {
        return Ok(None);
    };
    let harness = crate::harness::session_harness(&shared.db(), &id).map_err(internal)?;
    let profile = crate::profile::of_session_now(shared, &id)
        .map_err(|reason| Rejection::HarnessUnavailable { harness, reason })?;
    let bytes = crate::scheduler::attachment_bytes(text, attachments);
    let budget = crate::scheduler::carry_budget(bytes, text);
    continued(shared, parent, harness, &profile, Some(budget)).map(Some)
}

/// How a side chat of `harness` in `profile` continues `parent` as it is
/// now, its first prompt leaving `budget` bytes for the text it carries.
/// Without one it waits for that prompt: it has its seed alone, and
/// nothing of the agent's is looked at.
fn continued(
    shared: &Shared,
    parent: SessionId,
    harness: Harness,
    profile: &crate::profile::Profile,
    budget: Option<usize>,
) -> Result<Context, Rejection> {
    let session = parent.to_string();
    let internal = |message: String| Rejection::Internal { message };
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
    // The parent may have changed agent or profile since the side chat
    // opened: its agent session is then none this one's agent can fork.
    let same = crate::harness::session_harness(&shared.db(), &session)
        .map_err(|e| internal(e.to_string()))?
        == harness
        && crate::profile::of_session_now(shared, &session).is_ok_and(|p| p.id == profile.id);
    let provider = provider.filter(|_| same);
    let running = match &live.turn {
        TurnState::Running { turn, .. } => Some(*turn),
        TurnState::Idle {} => None,
    };
    let mid_turn = running.is_some() || !live.open_requests.is_empty();
    let mut point = point(harness, &items, running, provider.is_some());
    let title = crate::command::shown_title(&shared.db(), &session, &live);
    let Some(budget) = budget else {
        return Ok(Context {
            provider: None,
            resume_at: String::new(),
            seed: seed(parent, title, mid_turn, &point),
            text: None,
        });
    };
    // As `session_forks.resume_at` holds it.
    let fork_at = |point: &Point| match point {
        Point::Reply { at, .. } => Some(at.clone()),
        Point::Whole { .. } => Some(ForkAt::Whole.to_stored().to_owned()),
        Point::Afresh { .. } | Point::None => None,
    };
    // One the agent can't fork there carries the conversation instead.
    if let (Some(at), Some(native)) = (fork_at(&point), &provider)
        && let Err(e) = crate::harness::driver(harness).fork_check(
            shared,
            profile,
            &session,
            native,
            ForkAt::stored(&at),
        )
    {
        eprintln!("chasmd: side chat of {session} starts afresh: {e}");
        point = point.afresh();
    }
    let resume_at = fork_at(&point);
    let provider = resume_at.as_ref().and(provider);
    let paste = |long: crate::attach::Long<'_>| {
        crate::attach::whole(&shared.paths, long, carry::PASTE_BYTES)
    };
    // More than the scheduler lets the first prompt carry would be left
    // owed to a later one.
    let text = context(&items, &point, &paste, budget).ok_or_else(|| Rejection::BadAttachment {
        reason: "the question is too long to start a side chat with".into(),
    })?;
    Ok(Context {
        provider,
        resume_at: resume_at.unwrap_or_default(),
        seed: seed(parent, title, mid_turn, &point),
        text: Some(text),
    })
}

/// Gives side chat `session` what it starts from, its first prompt being
/// queued in `tx`, unless another was meanwhile. Whether its seed changed,
/// and so what its timeline shows.
pub(crate) fn record_begun(
    tx: &Connection,
    session: &str,
    start: &Context,
) -> rusqlite::Result<bool> {
    if waits_for(tx, session)?.is_none() {
        return Ok(false);
    }
    tx.execute(
        "UPDATE sessions SET resume_from = ?1 WHERE session_id = ?2",
        params![start.provider, session],
    )?;
    tx.execute(
        "UPDATE session_forks SET resume_at = ?1, carry_text = ?2 WHERE session_id = ?3",
        params![start.resume_at, start.text, session],
    )?;
    let shown = crate::fork::seed(tx, session).ok().flatten();
    if shown.is_some_and(|s| s.iter().map(|i| &i.body).eq([&start.seed.body])) {
        return Ok(false);
    }
    let items = serde_json::to_string(&[&start.seed]).expect("items encode");
    tx.execute(
        "UPDATE session_forks SET items = ?1 WHERE session_id = ?2",
        params![items, session],
    )?;
    Ok(true)
}

/// The newest side chat of `parent` that waits for its first prompt and
/// has a pane in `owner`.
fn open_waiting(
    db: &Connection,
    parent: SessionId,
    owner: &WorktreeRef,
) -> rusqlite::Result<Option<SessionId>> {
    let shown: Vec<SessionId> = crate::layout::layouts(db)?
        .iter()
        .filter(|l| l.worktree == *owner)
        .flat_map(|l| l.bindings().into_iter().cloned().collect::<Vec<_>>())
        .filter_map(|b| match b {
            Binding::Agent { session } => Some(session),
            Binding::Terminal { .. } => None,
        })
        .collect();
    let mut newest = None;
    for session in shown {
        if waits_for(db, &session.to_string())? == Some(parent) {
            newest = newest.max(Some(session));
        }
    }
    Ok(newest)
}

/// Records `start` as side chat `session`'s of `parent`, made by `action`
/// in `tx`: the parent's choices, the agent session its first run forks,
/// its seed, and the text its first prompt carries.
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

/// Marks the queued prompts of side chat `session` to resume it from its
/// first run `run` when that run ended before its agent started a turn,
/// as one whose fork of the parent's session failed does: the resume
/// starts it afresh ([`crate::resume`]) rather than leaving its question
/// waiting. Only the first run is retried, so a failing agent isn't
/// started over and over.
pub(crate) fn retry_first(shared: &Shared, session: &str, run: &str) -> Result<(), String> {
    if run != "1" {
        return Ok(());
    }
    let waiting = {
        let db = shared.db();
        origin(&db, session).map_err(|e| e.to_string())?.is_some()
            && crate::fork::pending(&db, session)?.is_some()
            && crate::seal::ended(&db, session, run)
                .map_err(|e| e.to_string())?
                .is_some()
            // One stopped was meant to end.
            && !crate::stop::is_stopped(&db, session, chasm_model::RunSeq(1))
                .map_err(|e| e.to_string())?
            && db
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 \
                     AND status = 'queued' AND resume_from IS NULL)",
                    [session],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(|e| e.to_string())?
    };
    if !waiting || shared.engine().live(session)?.last_turn.is_some() {
        return Ok(());
    }
    eprintln!("chasmd: side chat {session}: its first run ended before a turn; resuming it");
    shared
        .db()
        .execute(
            "UPDATE prompts SET resume_from = ?2 WHERE session_id = ?1 \
             AND status = 'queued' AND resume_from IS NULL",
            [session, run],
        )
        .map(drop)
        .map_err(|e| e.to_string())
}

/// The side chat [`start`] or [`reopen`] shows, and where its pane is: its
/// window and pane.
pub(crate) type Shown = (SessionId, (WindowId, PaneId));

/// Starts side chat `session` of `parent`, allocated in `cwd` and
/// `profile` and starting as `start`, by `action` in `tx`: its row, with
/// the parent's choices, what it starts from, `question` queued as its
/// first prompt if there is one, and its pane beside the parent's in
/// `owner`, the parent's worktree. Without a question, one that already
/// waits for its first prompt in a pane there is shown instead, and
/// `session` isn't made. A rejection may leave rows written: the caller
/// rolls them back.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start(
    tx: &Connection,
    parent: SessionId,
    question: Option<&str>,
    (session, cwd, profile): crate::command::Allocated,
    start: &Start,
    owner: Option<&WorktreeRef>,
    action: ActionId,
    now: i64,
) -> rusqlite::Result<Result<Shown, Rejection>> {
    let id = parent.to_string();
    let reason = match crate::role::read(tx, &id)? {
        None => Some(Rejection::NotFound {}),
        // No side chat of a side chat.
        Some(SessionRole::SideChat { .. }) => Some(Rejection::Unsupported {}),
        Some(_) if crate::disposition::is_archived(tx, &id)? => Some(Rejection::Archived {}),
        // Putting files back for a rewind not recorded yet: what it
        // would continue is about to go.
        Some(_) if crate::rewind::stepping(tx, &id)? => Some(Rejection::WorktreeBusy {}),
        // A removal that ended since it was prepared took its directory;
        // one still running is fenced before.
        Some(_) if !Path::new(&cwd).is_dir() => Some(Rejection::CannotFork {
            reason: format!("{cwd} is gone"),
        }),
        Some(_) if owner.is_none() => Some(Rejection::NotPlaceable {}),
        Some(SessionRole::Ordinary {} | SessionRole::AutomationRun {}) => None,
    };
    if let Some(reason) = reason {
        return Ok(Err(reason));
    }
    let owner = owner.expect("checked above");
    if question.is_none()
        && let Some(open) = open_waiting(tx, parent, owner)?
    {
        let at = crate::layout::place_side_chat(tx, owner, parent, open)?;
        return Ok(at.map(|at| (open, at)));
    }
    crate::command::insert_with_role(
        tx,
        (session, &profile, &cwd),
        SessionRole::SideChat { of: parent },
        start.harness,
        start.ask_approvals,
        now,
    )?;
    // Always "Side chat": no title is generated for it.
    tx.execute(
        "UPDATE sessions SET title_claimed = 1 WHERE session_id = ?1",
        [session.to_string()],
    )?;
    record(tx, session, parent, &start.context, action)?;
    if let Some(question) = question {
        crate::command::queue(
            tx,
            now,
            crate::command::Prompt {
                action_id: action,
                session: &session.to_string(),
                text: question,
                attachments: &[],
                mode: chasm_protocol::SendMode::Queue,
                from: None,
            },
        )?;
    }
    let at = crate::layout::place_side_chat(tx, owner, parent, session)?;
    Ok(at.map(|at| (session, at)))
}

/// The parent of side chat `session`; `NotFound` for no session,
/// `Unsupported` for one that isn't a side chat.
pub(crate) fn parent_of(
    db: &Connection,
    session: SessionId,
) -> rusqlite::Result<Result<SessionId, Rejection>> {
    Ok(match crate::role::read(db, &session.to_string())? {
        None => Err(Rejection::NotFound {}),
        Some(SessionRole::SideChat { of }) => Ok(of),
        Some(SessionRole::Ordinary {} | SessionRole::AutomationRun {}) => {
            Err(Rejection::Unsupported {})
        }
    })
}

/// Shows side chat `session`, kept and not archived, beside its parent in
/// `owner`, the parent's worktree, as [`start`] places a new one, or
/// selects the pane showing it.
pub(crate) fn reopen(
    tx: &Connection,
    session: SessionId,
    owner: Option<&WorktreeRef>,
) -> rusqlite::Result<Result<Shown, Rejection>> {
    let parent = match parent_of(tx, session)? {
        Ok(parent) => parent,
        Err(reason) => return Ok(Err(reason)),
    };
    if crate::disposition::is_archived(tx, &session.to_string())? {
        return Ok(Err(Rejection::Archived {}));
    }
    match owner {
        Some(owner) => {
            Ok(crate::layout::place_side_chat(tx, owner, parent, session)?.map(|at| (session, at)))
        }
        None => Ok(Err(Rejection::NotPlaceable {})),
    }
}

/// What archiving side chats did, for the caller to act on once its
/// transaction commits.
#[derive(Default)]
pub(crate) struct Archived {
    /// The side chats archived.
    pub archived: Vec<SessionId>,
    /// What they had armed.
    pub stopped: chasm_protocol::Stopped,
    /// The runs whose stop was recorded and hasn't completed.
    pub stops: Vec<(String, String)>,
    /// Side chats never used, deleted instead ([`crate::discard`]).
    pub discarded: Vec<SessionId>,
}

/// Archives `parent`'s side chats not archived yet with it, by its `Archive`
/// action `action`, so an undo of that brings back the same ones: their
/// panes go, and a run of one is stopped, busy or not. One never used is
/// deleted instead.
pub(crate) fn archive_with(
    tx: &Connection,
    parent: SessionId,
    action: ActionId,
    now: i64,
) -> rusqlite::Result<Archived> {
    let mut out = Archived::default();
    let sides = unarchived(tx, parent)?;
    for id in sides {
        let side: SessionId = id
            .parse()
            .map_err(|_| rusqlite::Error::InvalidColumnName(format!("session_id {id:?}")))?;
        crate::layout::unbind_agent(tx, side)?;
        if crate::discard::discard(tx, side)? {
            out.discarded.push(side);
            continue;
        }
        out.stopped += crate::disposition::archive(tx, &id, action, now)?;
        out.stops.extend(stop_run(tx, &id, now)?);
        out.archived.push(side);
    }
    Ok(out)
}

/// Discards `parent`'s side chats never used, with their panes; those it
/// did.
pub(crate) fn discard_unused(
    tx: &Connection,
    parent: SessionId,
) -> rusqlite::Result<Vec<SessionId>> {
    let mut gone = Vec::new();
    for side in unarchived(tx, parent)? {
        let Ok(side) = side.parse::<SessionId>() else {
            continue;
        };
        if crate::discard::discard(tx, side)? {
            crate::layout::unbind_agent(tx, side)?;
            gone.push(side);
        }
    }
    Ok(gone)
}

/// The side chats that follow their parent into the archive.
pub(crate) fn unarchived(tx: &Connection, parent: SessionId) -> rusqlite::Result<Vec<String>> {
    tx.prepare_cached(
        "SELECT session_id FROM sessions s WHERE side_chat_of = ?1 \
             AND NOT EXISTS (SELECT 1 FROM dispositions d \
               WHERE d.session_id = s.session_id AND d.kind = 'archived')",
    )?
    .query_map([parent.to_string()], |r| r.get(0))?
    .collect()
}

/// Stops `session`'s current run, if it hasn't ended; else keeps a restart
/// it ended for from happening. The run whose stop is recorded and hasn't
/// completed, if any.
pub(crate) fn stop_run(
    tx: &Connection,
    session: &str,
    now: i64,
) -> rusqlite::Result<Option<(String, String)>> {
    let current: Option<String> = crate::session_row::current_run(tx, session)
        .optional()?
        .flatten();
    let Some(run) = current else {
        return Ok(None);
    };
    if crate::seal::ended(tx, session, &run)?.is_some() {
        crate::stop::take_restart(tx, session, &run)?;
        return Ok(None);
    }
    match crate::stop::request(tx, session, &run, now) {
        Ok(Requested::Accepted | Requested::Again { completed: false }) => {
            Ok(Some((session.to_owned(), run)))
        }
        Ok(Requested::Again { completed: true } | Requested::Ended) => Ok(None),
        Err(e) => Err(rusqlite::Error::InvalidColumnName(e)),
    }
}

/// The side chats archived by the same action as `parent`.
pub(crate) fn archived_with(tx: &Connection, parent: &str) -> rusqlite::Result<Vec<String>> {
    tx.prepare_cached(
        "SELECT s.session_id FROM sessions s \
         JOIN dispositions d ON d.session_id = s.session_id AND d.kind = 'archived' \
         JOIN dispositions p ON p.session_id = ?1 AND p.kind = 'archived' \
         WHERE s.side_chat_of = ?1 AND d.action_id = p.action_id",
    )?
    .query_map([parent], |r| r.get(0))?
    .collect()
}

/// How long [`delete`] waits for a side chat's run to stop before it is
/// answered `StopPending`, to be sent again.
const STOP_WAIT: Duration = Duration::from_secs(30);

/// `DeleteSideChat`: deletes side chat `session` for good. Archived by the
/// action, it takes no prompt and no run of it starts; its pane goes and
/// its run is stopped. Once that run's end is recorded, the transcripts
/// of the agent sessions it ran that no other chasm session ran or is to
/// resume, never its parent's, go to the Trash and leave the history
/// index, and its rows and directory go
/// ([`crate::history_delete::purge_side_chat`]). Sent again, it goes on
/// from where it is.
pub(crate) fn delete(
    shared: &Arc<Shared>,
    action_id: ActionId,
    action: &Action,
) -> Result<Option<Created>, Rejection> {
    let Action::DeleteSideChat { session } = action else {
        unreachable!("routed by its kind")
    };
    let internal = |e: rusqlite::Error| Rejection::Internal {
        message: e.to_string(),
    };
    let id = session.to_string();
    let stopping = fence(shared, *session, action_id, false).map_err(internal)??;
    fenced(shared, *session, stopping);
    let done = finish(shared, *session, &id);
    // One that can't go stays, with the reason, reachable again to try
    // again: not archived out of sight.
    if done.is_err() {
        unfence(shared, *session, action_id).map_err(internal)?;
    }
    done
}

/// Waits for side chat `session`'s run to stop, then deletes it.
fn finish(
    shared: &Arc<Shared>,
    session: SessionId,
    id: &str,
) -> Result<Option<Created>, Rejection> {
    let internal = |e: rusqlite::Error| Rejection::Internal {
        message: e.to_string(),
    };
    let id = id.to_owned();
    let deadline = Instant::now() + STOP_WAIT;
    while shared.resuming(&id) || !shared.with_db(|db| stopped(db, &id)).map_err(internal)? {
        if Instant::now() >= deadline {
            return Err(Rejection::StopPending {});
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Its actor has read all its run wrote, the agent sessions it ran
    // among it, before they are looked up.
    shared
        .engine()
        .live(&id)
        .map_err(|message| Rejection::Internal { message })?;
    let on_index = shared.clone();
    let purged = shared
        .history
        .between_syncs(move |index| crate::history_delete::purge_side_chat(&on_index, index, &id))
        .map_err(|reason| Rejection::CannotDelete { reason })??;
    if purged {
        crate::discard::forget(shared, &[session], false);
        crate::rewind::delete_dropped(shared);
        shared.publish(GlobalMsg::Workspace);
    }
    Ok(None)
}

/// Undoes [`fence`]'s archive of side chat `session`, if `action` made it,
/// so a delete that failed leaves it where its parent's menu lists it.
fn unfence(shared: &Shared, session: SessionId, action: ActionId) -> rusqlite::Result<()> {
    let id = session.to_string();
    let mut db = shared.db();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !crate::disposition::archived_by(&tx, &id, action)? {
        return Ok(());
    }
    crate::disposition::restore(&tx, &id, crate::now_ms())?;
    let st = shared.state();
    tx.commit()?;
    drop(st);
    drop(db);
    shared.wake_schedule();
    shared.engine().control_changed(&id);
    shared.publish(GlobalMsg::Disposition(session));
    Ok(())
}

/// On start, brings back the side chats a delete fenced and didn't finish:
/// archived, but not with their parent. Nothing else archives one alone.
/// A delete that is sent again fences and finishes it as before.
pub(crate) fn unfence_stranded(shared: &Shared) -> rusqlite::Result<usize> {
    let mut db = shared.db();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let n = restore_stranded(&tx)?;
    tx.commit()?;
    Ok(n)
}

fn restore_stranded(tx: &Connection) -> rusqlite::Result<usize> {
    let stranded: Vec<String> = tx
        .prepare(
            "SELECT s.session_id FROM sessions s \
             JOIN dispositions d ON d.session_id = s.session_id AND d.kind = 'archived' \
             WHERE s.side_chat_of IS NOT NULL AND NOT EXISTS (SELECT 1 FROM dispositions p \
               WHERE p.session_id = s.side_chat_of AND p.kind = 'archived' \
                 AND p.action_id = d.action_id)",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in &stranded {
        crate::disposition::restore(tx, id, crate::now_ms())?;
    }
    Ok(stranded.len())
}

/// Publishes that `session` was fenced and has its run, `stopping`, stopped.
fn fenced(shared: &Shared, session: SessionId, stopping: Option<(String, String)>) {
    // Archiving ended its watches: a check running stops at the next look.
    shared.wake_schedule();
    shared.publish(GlobalMsg::Disposition(session));
    shared.publish(GlobalMsg::Workspace);
    shared.engine().control_changed(&session.to_string());
    if let Some(key) = stopping {
        shared.wake_stop(crate::stop::Wake::Run(key));
    }
}

/// Deletes the chat of an automation's run for good, as [`delete`] does a
/// side chat, with its own side chats. Done for one already gone; one that
/// can't go yet stays archived, for the next try.
pub(crate) fn delete_run_chat(shared: &Arc<Shared>, session: SessionId) -> Result<(), Rejection> {
    let internal = |e: rusqlite::Error| Rejection::Internal {
        message: e.to_string(),
    };
    let chats: Vec<String> = shared
        .with_db(|db| {
            db.prepare(
                "SELECT session_id FROM sessions WHERE session_id = ?1 OR side_chat_of = ?1 \
                 ORDER BY side_chat_of IS NULL",
            )?
            .query_map([session.to_string()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()
        })
        .map_err(internal)?;
    let chats: Vec<(SessionId, String)> = (chats.into_iter())
        .map(|id| (id.parse().expect("a session ID"), id))
        .collect();
    // All of them before the first goes, which takes a while.
    for (chat, _) in &chats {
        let action = ActionId(ulid::Ulid::generate());
        let stopping = fence(shared, *chat, action, true).map_err(internal)??;
        fenced(shared, *chat, stopping);
    }
    for (chat, id) in &chats {
        finish(shared, *chat, id)?;
    }
    Ok(())
}

/// Archives side chat `session` by `action`, so that undoing an archive of
/// its parent doesn't bring it back, removes its pane and has its run
/// stopped: the run to wake the stop of. With `run_chat` it needn't be a
/// side chat.
fn fence(
    shared: &Shared,
    session: SessionId,
    action: ActionId,
    run_chat: bool,
) -> rusqlite::Result<Result<Option<(String, String)>, Rejection>> {
    let id = session.to_string();
    let now = crate::now_ms();
    let mut db = shared.db();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !run_chat && let Err(reason) = parent_of(&tx, session)? {
        return Ok(Err(reason));
    }
    if !crate::disposition::archived_by(&tx, &id, action)? {
        crate::disposition::archive(&tx, &id, action, now)?;
    }
    crate::layout::unbind_agent(&tx, session)?;
    let stopping = stop_run(&tx, &id, now)?;
    // Committed with the state lock held, as an action's writes are.
    let st = shared.state();
    tx.commit()?;
    drop(st);
    Ok(Ok(stopping))
}

/// Whether `session`'s run has ended, its end recorded, and no stop of it
/// is still to complete. A session with no row has nothing left to stop.
fn stopped(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM stop_intents i \
           WHERE i.session_id = ?1 AND i.completed_ms IS NULL) \
         AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.session_id = ?1 \
           AND s.current_run IS NOT NULL AND NOT EXISTS (SELECT 1 FROM runs r \
             WHERE r.session_id = s.session_id AND r.run_id = s.current_run))",
        [session],
        |r| r.get(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{Attachment, RunSeq, ToolKind, ToolOutcome, ToolResult};

    fn none(_: crate::attach::Long<'_>) -> Option<crate::attach::Whole> {
        None
    }

    /// [`context`] with all the room the carry allows.
    fn ctx(items: &[Item], point: &Point) -> String {
        context(items, point, &none, carry::MAX_BYTES).unwrap()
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
            steers: None,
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
            images: Vec::new(),
        });
        let body = ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            live_tail: None,
            waited_ms: 0,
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
        let at = point(Harness::Codex, &midway, None, true);
        let want = Point::Reply {
            reply: 1,
            at: "a1".into(),
        };
        assert_eq!(at, want);
        assert!(ctx(&midway, &at).contains("- Assistant: looking now"));
        let items = running_parent();
        for harness in [Harness::Claude, Harness::Codex] {
            let at = point(harness, &items, Some(turn(2)), true);
            let want = Point::Reply {
                reply: 1,
                at: "a1".into(),
            };
            assert_eq!(at, want, "{harness:?}");
            let idle = point(harness, &items[..4], None, true);
            let want = Point::Reply {
                reply: 3,
                at: "a2".into(),
            };
            assert_eq!(idle, want, "{harness:?}");
        }
    }

    /// Pi can't fork at a reply: it starts afresh, carried the
    /// conversation through the newest finished reply, idle or not.
    #[test]
    fn pi_starts_afresh() {
        let items = running_parent();
        assert_eq!(
            point(Harness::Pi, &items[..4], None, true),
            Point::Afresh { reply: 3 }
        );
        assert_eq!(
            point(Harness::Pi, &items, Some(turn(2)), true),
            Point::Afresh { reply: 1 }
        );
    }

    /// agy forks the whole of an idle parent's session, which the digest
    /// then has nothing to add to; a running one's would hold the turn so
    /// far, so it starts afresh.
    #[test]
    fn agy_forks_an_idle_parent_whole_and_a_running_one_afresh() {
        let items = running_parent();
        let idle = point(Harness::Agy, &items[..4], None, true);
        assert_eq!(idle, Point::Whole { reply: 3 });
        assert_eq!(ctx(&items[..4], &idle), FRAMING);
        assert_eq!(idle.afresh(), Point::Afresh { reply: 3 });
        assert_eq!(
            point(Harness::Agy, &items, Some(turn(2)), true),
            Point::Afresh { reply: 1 }
        );
        assert_eq!(
            point(Harness::Agy, &items[..4], None, false),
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
                point(harness, &items[2..], Some(turn(2)), true),
                Point::None,
                "{harness:?}"
            );
            assert_eq!(point(harness, &[], None, true), Point::None);
        }
        assert_eq!(
            point(Harness::Claude, &items[..2], None, false),
            Point::Afresh { reply: 1 }
        );
        let anchorless = [
            user(1, 1, "q"),
            reply(2, 1, ItemStatus::Complete, "a", None),
        ];
        assert_eq!(
            point(Harness::Codex, &anchorless, None, true),
            Point::Afresh { reply: 1 }
        );
        // An agent that can't fork there starts afresh from the same reply.
        let at = Point::Reply {
            reply: 3,
            at: "a".into(),
        };
        assert_eq!(at.afresh(), Point::Afresh { reply: 3 });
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
        let at = point(Harness::Claude, &items, Some(turn(2)), true);
        let text = ctx(&items, &at);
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
        let idle = point(Harness::Claude, &items[..4], None, true);
        assert_eq!(ctx(&items[..4], &idle), FRAMING);
        // No finished reply: all of it.
        let fresh = ctx(&items[2..], &Point::None);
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
        let text = ctx(&items, &Point::None);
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

    /// Whatever the scheduler leaves of a write, the text fits it, the
    /// digest trimmed first; with room for less than the framing there is
    /// none, which `prepare` rejects the question for, rather than let
    /// the first prompt go without it.
    #[test]
    fn the_context_fits_the_budget_or_is_none() {
        let items: Vec<Item> = (0..200)
            .map(|n| user(n, 1, &format!("question {n} {}", "pad ".repeat(20))))
            .collect();
        let afresh = Point::Afresh { reply: 0 };
        let mut items = items;
        items[0] = reply(0, 1, ItemStatus::Complete, "an answer", None);
        for point in [&Point::None, &afresh] {
            assert_eq!(context(&items, point, &none, FRAMING.len() - 1), None);
            assert_eq!(
                context(&items, point, &none, FRAMING.len()).as_deref(),
                Some(FRAMING)
            );
            for budget in (FRAMING.len()..4_000).step_by(37) {
                let text = context(&items, point, &none, budget).unwrap();
                assert!(text.len() <= budget, "{} > {budget}", text.len());
                assert!(text.contains(FRAMING));
            }
            let text = context(&items, point, &none, 2_000).unwrap();
            assert!(text.contains("question 199 "), "{text}");
        }
        // The scheduler's own budget, for the longest question it allows.
        let most = chasm_shim_protocol::MAX_WRITE / 2;
        let mut question = "q".repeat(most - FRAMING.len());
        let room = crate::scheduler::carry_budget(0, &question);
        assert_eq!(room, FRAMING.len());
        assert!(context(&items, &Point::None, &none, room).is_some());
        question.push('q');
        let room = crate::scheduler::carry_budget(0, &question);
        assert_eq!(context(&items, &Point::None, &none, room), None);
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
                    terminal: None,
                }],
                source: None,
                steers: None,
            },
        );
        let launch = |n: u32, status: ItemStatus, background: bool| {
            let body = ItemBody::Subagent {
                task: None,
                description: "explore the dock".into(),
                prompt: String::new(),
                result: None,
                ended_ms: None,
                agent: chasm_model::AgentInfo {
                    background,
                    launch_ack: background.then(|| "Async agent launched".into()),
                    ..Default::default()
                },
            };
            item(n, 1, status, body)
        };
        let report = |n: u32, outcome, text: Option<&str>| {
            let mut report = item(
                n,
                1,
                ItemStatus::Complete,
                ItemBody::SubagentReport {
                    task: chasm_model::TaskId("t".into()),
                    launch: None,
                    title: "explore the dock".into(),
                    model: None,
                    agent_type: None,
                    outcome,
                    text: text.map(str::to_owned),
                    stats: Default::default(),
                    output_file: None,
                },
            );
            report.turn = None;
            report
        };
        let lines: Vec<String> = [
            inner,
            failed,
            cut,
            long,
            pasted,
            launch(7, ItemStatus::Complete, true),
            launch(8, ItemStatus::Interrupted, true),
            launch(9, ItemStatus::Streaming, false),
            report(
                10,
                chasm_model::SubagentOutcome::Finished,
                Some("Found it.\nIn dock.rs."),
            ),
            report(11, chasm_model::SubagentOutcome::Stopped, None),
            {
                let mut untitled = report(12, chasm_model::SubagentOutcome::Failed, None);
                if let ItemBody::SubagentReport { title, .. } = &mut untitled.body {
                    title.clear();
                }
                untitled
            },
        ]
        .iter()
        .filter_map(line)
        .collect();
        assert_eq!(lines.len(), 10, "{lines:?}");
        assert_eq!(lines[9], "- Subagent report (failed)");
        assert_eq!(
            lines[4],
            "- Subagent: explore the dock (running in the background)"
        );
        assert_eq!(lines[5], "- Subagent: explore the dock (unfinished)");
        assert_eq!(lines[6], "- Subagent: explore the dock (running)");
        assert_eq!(
            lines[7],
            "- Subagent report: explore the dock (ok): Found it. In dock.rs."
        );
        assert_eq!(
            lines[8],
            "- Subagent report: explore the dock (interrupted)"
        );
        assert_eq!(lines[0], "- Tool Bash: make (failed)");
        assert_eq!(lines[1], "- Tool Bash: sleep 9 (unfinished)");
        assert!(lines[2].starts_with("- Assistant: éé"), "{}", lines[2]);
        assert!(lines[2].ends_with("[…] (cut off)"), "{}", lines[2]);
        assert!(lines[2].len() < SAID_BYTES + 50);
        assert_eq!(lines[3], "- User: (1 attachments)");
    }

    /// A Pi side chat is carried the conversation through the
    /// newest finished reply, then the framing and the digest of the turn
    /// that runs.
    #[test]
    fn a_busy_pi_side_chat_carries_the_whole_conversation() {
        let items = running_parent();
        let at = point(Harness::Pi, &items, Some(turn(2)), true);
        let text = ctx(&items, &at);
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
        let at = point(Harness::Claude, &items, Some(turn(2)), true);
        let start = Context {
            provider: Some("native".into()),
            resume_at: "a1".into(),
            seed: seed(parent, Some("Parent".into()), true, &at),
            text: Some(ctx(&items, &at)),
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
        assert_eq!(owed_text(&db, &id, action).unwrap(), start.text);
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

    /// A delete that waited while another purged the side chat sees it
    /// stopped, so it goes on to find nothing left to delete.
    #[test]
    fn a_side_chat_with_no_row_is_stopped() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let (child, _) = ids();
        let id = child.to_string();
        assert!(stopped(&db, &id).unwrap());
        // With a run recorded as current but not ended, it is not.
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, harness, current_run, \
             created_at) VALUES (?1, 'default', '/tmp', 'pi', 'r1', 0)",
            [&id],
        )
        .unwrap();
        assert!(!stopped(&db, &id).unwrap());
    }

    /// A side chat archived apart from its parent is a delete left half
    /// done and is brought back; one archived with its parent stays.
    #[test]
    fn a_half_deleted_side_chat_is_brought_back_on_start() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        for (id, of) in [("p", None), ("alone", Some("p")), ("with", Some("p"))] {
            db.execute(
                "INSERT INTO sessions (session_id, profile_id, cwd, harness, created_at, \
                 side_chat_of) VALUES (?1, 'default', '/', 'pi', 0, ?2)",
                params![id, of],
            )
            .unwrap();
        }
        let (a, b): (ActionId, ActionId) = (
            "01JEB6Q9X1Y2Z3A4B5C6D7E8H7".parse().unwrap(),
            "01JEB6Q9X1Y2Z3A4B5C6D7E8H8".parse().unwrap(),
        );
        for (id, action) in [("p", a), ("with", a), ("alone", b)] {
            crate::disposition::archive(&db, id, action, 0).unwrap();
        }
        assert_eq!(restore_stranded(&db).unwrap(), 1);
        assert!(!crate::disposition::is_archived(&db, "alone").unwrap());
        assert!(crate::disposition::is_archived(&db, "with").unwrap());
        assert!(crate::disposition::is_archived(&db, "p").unwrap());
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
            text: Some(FRAMING.into()),
        };
        let action = "01JEB6Q9X1Y2Z3A4B5C6D7E8H7".parse().unwrap();
        record(&db, child, parent, &start, action).unwrap();
        let id = child.to_string();
        assert!(crate::fork::pending(&db, &id).unwrap().is_none());
        assert!(crate::fork::seed(&db, &id).unwrap().is_some());
        assert!(crate::carry::owed(&db, &id).unwrap().is_some());
    }
}
