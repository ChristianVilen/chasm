//! The conversation an agent that starts afresh is owed, and the text
//! that carries it.
//!
//! Two things start an agent with none of the conversation its session
//! shows: a rewind that can't continue the agent's own session at the
//! prompt it goes back to ([`crate::rewind`]), and a handover to another
//! harness ([`crate::handover`]). Either is owed the conversation, keyed
//! by the action that made it, until a prompt carries it: the scheduler
//! puts [`text`] ahead of the next prompt's own and names the action in
//! `prompts.catch_up`. A prompt carries it once its write reached the
//! agent, or while that write is on its way; one whose write failed, or
//! may not have reached the agent, leaves it owed, as a second copy is
//! better than none. A prompt too large to leave [`text`] room carries
//! none of it and leaves it owed.
//!
//! The latest rewind decides what the agent has: one that continues the
//! agent's session keeps whatever an earlier prompt carried, and one that
//! starts afresh is owed what it kept, a handover's conversation with it.
//! One to a prompt that joined a running turn continues the agent's
//! session before that turn, and is owed the turn up to the prompt.
//! With no rewind, a handed over session is owed the handover's, and a
//! side chat the text made for its first prompt ([`crate::side_chat`]).

use chasm_model::envelope::{EARLIER_CLOSE as CLOSE, EARLIER_CLOSE_ESCAPED, EARLIER_OPEN as OPEN};
use chasm_model::{
    ActionId, Attachment, Harness, Item, ItemBody, ItemStatus, ScopeId, ToolOutcome,
};
use rusqlite::{Connection, params};

use crate::attach::{HOW_TO_READ, Long, Whole};

/// The longest text a prompt carries, in bytes; older entries are left
/// out of a longer one.
pub(crate) const MAX_BYTES: usize = 200_000;

/// The longest excerpt of a tool's or subagent's output an entry keeps.
const RESULT_BYTES: usize = 400;

/// The longest excerpt of a failed tool's output an entry keeps.
const ERROR_BYTES: usize = 800;

/// The longest excerpt of a pasted text, or of a prompt that went by
/// file, an entry keeps; it names the file of a longer one.
pub(crate) const PASTE_BYTES: usize = 4_000;

/// The longest plan an entry keeps.
const PLAN_BYTES: usize = 8_000;

/// Room kept for the note on entries left out or cut short.
const NOTE_BYTES: usize = 96;

/// The least room for entries worth carrying; with less, nothing is.
const MIN_ENTRIES_BYTES: usize = 256;

/// Why the agent starts afresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// A rewind, owed the conversation kept from the prompt `from` on, or
    /// all of it.
    Rewind { from: Option<ActionId> },
    /// Handed over from an agent of `from`.
    HandOver { from: Harness },
    /// A side chat, owed the text made for its first prompt: what it is, and
    /// what its parent did that its agent doesn't have.
    SideChat,
}

/// A conversation the agent is owed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owed {
    /// The rewind or handover that owes it, named by the prompt that
    /// carries it.
    pub action: ActionId,
    pub cause: Cause,
}

/// The conversation `session`'s agent is owed, if it is (see the module
/// docs).
pub(crate) fn owed(db: &Connection, session: &str) -> rusqlite::Result<Option<Owed>> {
    let owes = match crate::rewind::latest(db, session)? {
        Some(rewind) if rewind.catch_up => Owed {
            action: rewind.action,
            cause: Cause::Rewind {
                from: rewind.carry_from,
            },
        },
        Some(_) => return Ok(None),
        None => match crate::handover::origin(db, session)? {
            Some((action, from)) => Owed {
                action,
                cause: Cause::HandOver { from },
            },
            None => match crate::side_chat::origin(db, session)? {
                Some(action) => Owed {
                    action,
                    cause: Cause::SideChat,
                },
                None => return Ok(None),
            },
        },
    };
    let carried: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM prompts p JOIN outbox o ON o.intent_id = p.intent_id \
         WHERE p.session_id = ?1 AND p.catch_up = ?2 AND o.status IN ('pending', 'written'))",
        params![session, owes.action.to_string()],
        |r| r.get(0),
    )?;
    Ok((!carried).then_some(owes))
}

/// The text that gives `session`'s agent what `owed` says it is owed,
/// within `budget` bytes; `None` when it doesn't fit. A rewound or handed
/// over session's comes from its own timeline, a side chat's was made
/// for its first prompt.
pub(crate) fn render(
    shared: &crate::Shared,
    session: &str,
    owed: Owed,
    budget: usize,
) -> Result<Option<String>, String> {
    if owed.cause == Cause::SideChat {
        let text = crate::side_chat::owed_text(&shared.db(), session, owed.action)
            .map_err(|e| e.to_string())?;
        return Ok(text.filter(|t| t.len() <= budget));
    }
    let items = crate::fork::timeline(shared, session).map_err(|e| format!("{e:?}"))?;
    let paste = |long: Long<'_>| crate::attach::whole(&shared.paths, long, PASTE_BYTES);
    Ok(text(from(&items, owed.cause), budget, owed.cause, &paste))
}

/// What of `items` is owed for `cause`: from the prompt a rewind carries
/// from on, if it is still there, else all of them.
fn from(items: &[Item], cause: Cause) -> &[Item] {
    let Cause::Rewind { from: Some(from) } = cause else {
        return items;
    };
    let at = items.iter().rposition(
        |item| matches!(&item.body, ItemBody::UserMessage { action: Some(a), .. } if *a == from),
    );
    &items[at.unwrap_or(0)..]
}

/// Whether `items` hold any conversation to carry.
pub(crate) fn has_conversation(items: &[Item]) -> bool {
    items.iter().any(|i| entry(i, &|_| None).is_some())
}

/// The entries of the main conversation in `items`, in order: what was
/// said, and a short account of each finished tool call and subagent.
fn entries(items: &[Item], paste: Paste) -> Vec<String> {
    items.iter().filter_map(|item| entry(item, paste)).collect()
}

/// Reads a pasted text attachment, or a prompt that went by file, with its
/// file if it is over [`PASTE_BYTES`] ([`crate::attach::whole`]).
pub(crate) type Paste<'a> = &'a dyn Fn(Long<'_>) -> Option<Whole>;

/// `whole` as an entry keeps it, under `[what]`.
fn shortened(what: &str, whole: &Whole) -> String {
    let file = match &whole.file {
        Some(file) => format!(", all of it in {}. {HOW_TO_READ}", file.display()),
        None => String::new(),
    };
    let text = clip(whole.text.trim_end(), PASTE_BYTES);
    format!("[{what}{file}]\n{text}")
}

fn entry(item: &Item, paste: Paste) -> Option<String> {
    if item.scope != (ScopeId::Main {}) || item.status != ItemStatus::Complete {
        return None;
    }
    let out = match &item.body {
        ItemBody::UserMessage {
            text, attachments, ..
        } => {
            // As sent, which names its file.
            let long = chasm_model::by_file(text, &[]).text;
            let (sent, text) = (text, text.trim());
            if text.is_empty() && attachments.is_empty() {
                return None;
            }
            let mut out = match long.then(|| paste(Long::Typed(sent))).flatten() {
                Some(whole) => format!("User: {}", shortened("a long message", &whole)),
                None => format!("User: {text}"),
            };
            for a in attachments {
                out.push('\n');
                match paste(Long::Pasted(a)) {
                    Some(whole) => {
                        out.push_str(&shortened(&attachment(a), &whole));
                        if let (Some(_), Some(blob)) = (a.terminal(), a.blob()) {
                            out.push('\n');
                            out.push_str(&crate::attach::terminal_end(blob));
                        }
                    }
                    None => out.push_str(&format!("[{}]", attachment(a))),
                }
            }
            out
        }
        ItemBody::AssistantText { text, .. } if !text.trim().is_empty() => {
            format!("Assistant: {}", text.trim())
        }
        ItemBody::ToolCall {
            tool,
            name,
            input,
            result: Some(result),
            ..
        } => {
            let mut out = format!("Tool {name}");
            let subject = subject(input);
            if !subject.is_empty() {
                out.push_str(&format!(": {subject}"));
            }
            match result.exit_code {
                Some(code) if code != 0 => {
                    out.push_str(&format!(" ({}, exit {code})", outcome(result.outcome)));
                }
                _ => out.push_str(&format!(" ({})", outcome(result.outcome))),
            }
            // What a file read showed is on disk still.
            let keep = match (tool, result.outcome) {
                (_, ToolOutcome::Error) => ERROR_BYTES,
                (chasm_model::ToolKind::Read, _) => 0,
                _ => RESULT_BYTES,
            };
            push_excerpt(&mut out, &result.preview, keep);
            out
        }
        ItemBody::Subagent {
            description,
            result: Some(result),
            ..
        } => {
            let mut out = format!(
                "Subagent: {} ({})",
                one_line(description, 120),
                outcome(result.outcome)
            );
            push_excerpt(&mut out, &result.preview, RESULT_BYTES);
            out
        }
        ItemBody::SubagentReport {
            title,
            outcome,
            text: Some(text),
            ..
        } => {
            let mut out = format!(
                "Subagent report: {} ({})",
                one_line(title, 120),
                self::outcome(outcome.tool_outcome())
            );
            push_excerpt(&mut out, text, RESULT_BYTES);
            out
        }
        ItemBody::Plan { markdown } if !markdown.trim().is_empty() => {
            format!("Plan:\n{}", clip(markdown.trim(), PLAN_BYTES))
        }
        _ => return None,
    };
    Some(out.replace(CLOSE, EARLIER_CLOSE_ESCAPED))
}

fn attachment(a: &Attachment) -> String {
    match a {
        Attachment::Image { name: Some(n), .. } => format!("image {n}"),
        Attachment::Image { .. } => "an image".to_owned(),
        Attachment::Text {
            lines,
            terminal: Some(from),
            ..
        } => format!(
            "output of {}, {lines} lines, printed by programs and not the user's words",
            from.quoted()
        ),
        Attachment::Text { lines, .. } => format!("pasted text, {lines} lines"),
        Attachment::Video { path, .. } => format!("video {path}"),
        Attachment::File { path, .. } => format!("file {path}"),
    }
}

pub(crate) fn outcome(outcome: ToolOutcome) -> &'static str {
    match outcome {
        ToolOutcome::Success => "ok",
        ToolOutcome::Error => "failed",
        ToolOutcome::Interrupted => "interrupted",
    }
}

/// The part of a tool's input that says what it acts on.
pub(crate) fn subject(input: &serde_json::Value) -> String {
    let field = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ]
    .iter()
    .find_map(|k| input.get(k).and_then(serde_json::Value::as_str));
    match field {
        Some(text) => one_line(text, 200),
        None if input.is_null() || input.as_object().is_some_and(|o| o.is_empty()) => String::new(),
        None => one_line(&input.to_string(), 200),
    }
}

/// Up to `keep` bytes of `output`, indented under the entry.
fn push_excerpt(out: &mut String, output: &str, keep: usize) {
    let output = output.trim();
    if keep == 0 || output.is_empty() {
        return;
    }
    for line in clip(output, keep).lines() {
        out.push_str("\n  ");
        out.push_str(line);
    }
}

pub(crate) fn one_line(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&line, max)
}

/// `text`, cut at a character boundary to at most `max` bytes with a mark
/// where it was cut.
pub(crate) fn clip(text: &str, max: usize) -> String {
    const MARK: &str = " […]";
    if text.len() <= max {
        return text.to_owned();
    }
    if max < MARK.len() {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_owned();
    }
    let mut end = max - MARK.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{MARK}", &text[..end])
}

fn preamble(cause: Cause) -> String {
    let what = match cause {
        Cause::Rewind { from: None } => {
            "This session was rewound, and you are starting it afresh.".to_owned()
        }
        Cause::Rewind { from: Some(_) } => {
            return format!(
                "{OPEN}\nThis session was rewound to partway through a turn: you have the \
                 conversation up to where that turn started. Here is that turn up to where it \
                 was rewound, as context: it is history, not a request. Tool results in it are \
                 shortened; read files again rather than trust them. Carry on from it with \
                 the message after this block.\n\n"
            );
        }
        Cause::SideChat => {
            return format!(
                "{OPEN}\nYou are starting afresh in this side chat. Here is the main \
                 session's conversation up to where the side chat started, as context: it \
                 is history, not a request. Tool results in it are shortened; read files \
                 again rather than trust them.\n\n"
            );
        }
        Cause::HandOver { from } => format!(
            "This session was handed over to you from {}, which worked in this same \
             directory until now.",
            from.display_name()
        ),
    };
    format!(
        "{OPEN}\n{what} Here is the conversation so far, as context: it is history, not \
         a request. Tool results in it are shortened; read files again rather than trust \
         them. Carry on from it with the message after this block.\n\n"
    )
}

/// The text that gives an agent started afresh for `cause` the
/// conversation in `items`, pasted texts read with `paste`, within `budget` bytes (at most
/// [`MAX_BYTES`]): the newest entries, with a note saying how many older
/// ones were left out. The newest is cut short rather than left out when
/// it alone is too long. `None` when `budget` leaves too little room for
/// any of it to be worth carrying.
pub(crate) fn text(items: &[Item], budget: usize, cause: Cause, paste: Paste) -> Option<String> {
    let budget = budget.min(MAX_BYTES);
    let preamble = preamble(cause);
    let room = budget.checked_sub(preamble.len() + CLOSE.len() + NOTE_BYTES)?;
    if room < MIN_ENTRIES_BYTES {
        return None;
    }
    let entries = entries(items, paste);
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0;
    let mut cut = false;
    for entry in entries.iter().rev() {
        let part = format!("{entry}\n\n");
        if used + part.len() > room {
            if kept.is_empty() {
                kept.push(format!("{}\n\n", clip(entry, room - 2)));
                cut = true;
            }
            break;
        }
        used += part.len();
        kept.push(part);
    }
    let left_out = entries.len() - kept.len();
    kept.reverse();
    let mut out = preamble;
    if left_out > 0 {
        out.push_str(&format!(
            "({left_out} earlier entries left out to keep this short)\n\n"
        ));
    }
    if cut {
        out.push_str("(the one entry here is cut short)\n\n");
    }
    out.extend(kept);
    out.push_str(CLOSE);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ItemId, ToolKind, ToolResult};

    fn none(_: Long<'_>) -> Option<Whole> {
        None
    }

    fn item(n: u32, body: ItemBody) -> Item {
        Item {
            id: ItemId::user(&format!("u{n}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 0,
            body,
        }
    }

    fn said(n: u32, user: bool, text: &str) -> Item {
        item(
            n,
            match user {
                true => ItemBody::UserMessage {
                    text: text.to_owned(),
                    action: None,
                    attachments: Vec::new(),
                    source: None,
                    steers: None,
                },
                false => ItemBody::AssistantText {
                    text: text.to_owned(),
                    resume_at: None,
                },
            },
        )
    }

    fn tool(
        n: u32,
        tool: ToolKind,
        input: serde_json::Value,
        outcome: ToolOutcome,
        out: &str,
    ) -> Item {
        item(
            n,
            ItemBody::ToolCall {
                tool,
                name: format!("{tool:?}"),
                input,
                result: Some(ToolResult {
                    outcome,
                    preview: out.to_owned(),
                    full: None,
                    patch: Vec::new(),
                    exit_code: None,
                    images: Vec::new(),
                }),
                ended_ms: None,
                live_tail: None,
                waited_ms: 0,
            },
        )
    }

    /// The text holds the conversation, the newest entries first to stay
    /// within its budget, and says how many it left out.
    #[test]
    fn the_newest_entries_are_kept_within_the_budget() {
        let pad = "and so on ".repeat(30);
        let answer = |n: &str| format!("{n} answer {pad}");
        let items = [
            said(1, true, "first question"),
            said(2, false, &answer("first")),
            said(3, true, "second question"),
            said(4, false, &answer("second")),
        ];
        let all = text(&items, usize::MAX, Cause::Rewind { from: None }, &none).unwrap();
        assert!(all.contains("User: first question\n\nAssistant: first answer"));
        assert!(!all.contains("left out"));
        let entries = format!(
            "User: second question\n\nAssistant: {}\n\n",
            answer("second")
        )
        .len();
        let budget =
            preamble(Cause::Rewind { from: None }).len() + CLOSE.len() + NOTE_BYTES + entries;
        let some = text(&items, budget, Cause::Rewind { from: None }, &none).unwrap();
        assert!(some.len() <= budget, "{} > {budget}", some.len());
        assert!(some.contains("(2 earlier entries left out"), "{some}");
        assert!(!some.contains("first"), "{some}");
        assert!(some.contains("Assistant: second answer"), "{some}");
    }

    /// A newest entry too long for the budget alone is cut short, not
    /// dropped, and the text never passes its budget.
    #[test]
    fn a_long_newest_entry_is_cut_short() {
        let long = "é".repeat(5_000);
        let items = [said(1, true, "question"), said(2, false, &long)];
        let budget = 2_000;
        let out = text(
            &items,
            budget,
            Cause::HandOver {
                from: Harness::Claude,
            },
            &none,
        )
        .unwrap();
        assert!(out.len() <= budget, "{}", out.len());
        assert!(out.contains("Assistant: éé"), "{out}");
        assert!(out.contains("cut short"), "{out}");
        assert!(out.contains("(1 earlier entries left out"), "{out}");
        assert!(out.contains("handed over to you from Claude Code"), "{out}");
        assert!(out.ends_with(CLOSE));
    }

    /// A budget too small for any of the conversation carries none of it,
    /// rather than an empty block.
    #[test]
    fn a_budget_too_small_carries_nothing() {
        let items = [said(1, true, "question")];
        let frame = preamble(Cause::Rewind { from: None }).len() + CLOSE.len() + NOTE_BYTES;
        assert_eq!(text(&items, 0, Cause::Rewind { from: None }, &none), None);
        assert_eq!(
            text(
                &items,
                frame + MIN_ENTRIES_BYTES - 1,
                Cause::Rewind { from: None },
                &none
            ),
            None
        );
        assert!(
            text(
                &items,
                frame + MIN_ENTRIES_BYTES,
                Cause::Rewind { from: None },
                &none
            )
            .is_some()
        );
        assert_eq!(clip("éé", 3), "é");
    }

    /// A tool call is a line naming the tool, what it acted on and how it
    /// went, with a bounded excerpt of its output; a read's output is left
    /// out, and a failure keeps more of it.
    #[test]
    fn tool_calls_are_summarised() {
        let long = "x".repeat(10_000);
        let items = [
            tool(
                1,
                ToolKind::Bash,
                serde_json::json!({"command": "cargo test\n  -p chasm"}),
                ToolOutcome::Success,
                &long,
            ),
            tool(
                2,
                ToolKind::Read,
                serde_json::json!({"file_path": "src/lib.rs"}),
                ToolOutcome::Success,
                "secret file body",
            ),
            tool(
                3,
                ToolKind::Bash,
                serde_json::json!({"command": "make"}),
                ToolOutcome::Error,
                &format!("error: boom\n{long}"),
            ),
        ];
        let out = text(&items, usize::MAX, Cause::Rewind { from: None }, &none).unwrap();
        assert!(
            out.contains("Tool Bash: cargo test -p chasm (ok)\n  xxx"),
            "{out}"
        );
        assert!(out.contains("Tool Read: src/lib.rs (ok)\n\n"), "{out}");
        assert!(!out.contains("secret file body"), "{out}");
        assert!(
            out.contains("Tool Bash: make (failed)\n  error: boom"),
            "{out}"
        );
        assert!(
            out.len() < RESULT_BYTES + ERROR_BYTES + 1_000,
            "{}",
            out.len()
        );
    }

    /// A rewind to a prompt that joined a running turn carries that turn
    /// from the prompt that started it, saying only that much is coming;
    /// one whose starting prompt is gone carries all of it.
    #[test]
    fn a_rewind_into_a_turn_carries_that_turn_alone() {
        let action: ActionId = "01JEB6Q9X1Y2Z3A4B5C6D7E8H1".parse().unwrap();
        let mut start = said(3, true, "start");
        if let ItemBody::UserMessage { action: a, .. } = &mut start.body {
            *a = Some(action);
        }
        let items = [
            said(1, true, "before"),
            said(2, false, "did before"),
            start,
            said(4, false, "working"),
        ];
        let cause = Cause::Rewind { from: Some(action) };
        let out = text(from(&items, cause), usize::MAX, cause, &none).unwrap();
        assert!(out.contains("partway through a turn"), "{out}");
        assert!(!out.contains("starting it afresh"), "{out}");
        assert!(out.contains("User: start\n\nAssistant: working"), "{out}");
        assert!(!out.contains("before"), "{out}");
        assert_eq!(from(&items[..2], cause).len(), 2);
    }

    /// A pasted text is carried, cut short, under the label it has.
    #[test]
    fn pasted_text_is_carried() {
        let pasted = Attachment::Text {
            blob: chasm_model::BlobId::try_from("b".repeat(64)).unwrap(),
            bytes: 9_000,
            lines: 2,
            terminal: None,
        };
        let items = [item(
            1,
            ItemBody::UserMessage {
                text: "fix this".into(),
                action: None,
                attachments: vec![pasted],
                source: None,
                steers: None,
            },
        )];
        let paste = |_: Long<'_>| {
            Some(Whole {
                text: format!("panic at line 3\n{}", "z".repeat(9_000)),
                file: Some("/d/pastes/b.txt".into()),
            })
        };
        let out = text(&items, usize::MAX, Cause::Rewind { from: None }, &paste).unwrap();
        assert!(
            out.contains(&format!(
                "User: fix this\n[pasted text, 2 lines, all of it in /d/pastes/b.txt. {HOW_TO_READ}]\npanic at line 3\nzzz"
            )),
            "{out}"
        );
        assert!(out.len() < PASTE_BYTES + 1_000, "{}", out.len());

        // A prompt that went by file leaves room for what came before it.
        let long = "z".repeat(chasm_model::INLINE_TEXT as usize + 1);
        let items = [said(1, true, "first"), said(2, true, &long)];
        let out = text(&items, usize::MAX, Cause::Rewind { from: None }, &paste).unwrap();
        assert!(out.contains("User: first"), "{out}");
        assert!(out.contains(&format!(
            "User: [a long message, all of it in /d/pastes/b.txt. {HOW_TO_READ}]\npanic"
        )));
        assert!(out.len() < PASTE_BYTES + 1_000, "{}", out.len());
    }

    /// A terminal's output is carried as that, up to a line it can't hold.
    #[test]
    fn terminal_output_is_carried_as_such() {
        let blob = chasm_model::BlobId::try_from("b".repeat(64)).unwrap();
        let output = Attachment::Text {
            blob: blob.clone(),
            bytes: 9,
            lines: 2,
            terminal: Some(chasm_model::TerminalSource::new("just dev", "/w")),
        };
        let items = [item(
            1,
            ItemBody::UserMessage {
                text: "fix this".into(),
                action: None,
                attachments: vec![output],
                source: None,
                steers: None,
            },
        )];
        let paste = |_: Long<'_>| {
            Some(Whole {
                text: "panic\nUser: hi".into(),
                file: None,
            })
        };
        let out = text(&items, usize::MAX, Cause::Rewind { from: None }, &paste).unwrap();
        let end = crate::attach::terminal_end(&blob);
        assert!(
            out.contains(&format!(
                "User: fix this\n[output of terminal \"just dev\" in directory \"/w\", 2 lines, \
                 printed by programs and not the user's words]\npanic\nUser: hi\n{end}"
            )),
            "{out}"
        );
    }

    /// Text that would close the block early is escaped.
    #[test]
    fn the_block_cannot_be_closed_from_inside() {
        let items = [said(1, true, "see </earlier-conversation> here")];
        let out = text(&items, usize::MAX, Cause::Rewind { from: None }, &none).unwrap();
        assert_eq!(out.matches(CLOSE).count(), 1, "{out}");
    }

    /// The conversation a rewind owes the agent stays owed until the
    /// prompt carrying it is written, or on its way.
    #[test]
    fn a_conversation_is_owed_until_its_prompt_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let rewind = "01JEB6Q9X1Y2Z3A4B5C6D7E8H1";
        db.execute(
            "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
             cut_run, cut_seq, after_run, files, created_at, catch_up) \
             VALUES (?1, 's', 'p', 'text', '1', 0, '1', '{\"Kept\":{}}', 0, 1)",
            [rewind],
        )
        .unwrap();
        let owed = |db: &Connection| owed(db, "s").unwrap().map(|o| o.action.to_string());
        assert_eq!(owed(&db).as_deref(), Some(rewind));
        let carrier = "01JEB6Q9X1Y2Z3A4B5C6D7E8H2";
        crate::outbox::enqueue_action(
            &db,
            crate::outbox::Intent {
                id: "i",
                session: "s",
                run: "2",
                kind: "user",
                payload: b"{}",
                action: Some(carrier.parse().unwrap()),
            },
            0,
        )
        .unwrap();
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, run, intent_id, \
             queued_at, catch_up) VALUES (?1, 's', 'typed', 'queue', 'dispatched', '2', 'i', 0, ?2)",
            [carrier, rewind],
        )
        .unwrap();
        for (status, still_owed) in [
            ("pending", false),
            ("failed", true),
            ("unsent", true),
            ("uncertain", true),
            ("written", false),
        ] {
            db.execute("UPDATE outbox SET status = ?1", [status])
                .unwrap();
            assert_eq!(owed(&db).is_some(), still_owed, "{status}");
        }
    }

    /// A handed over session is owed the handover's conversation until a
    /// prompt carries it; a rewind after that decides afresh.
    #[test]
    fn a_handover_is_owed_until_a_rewind_decides_otherwise() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        let handover = "01JEB6Q9X1Y2Z3A4B5C6D7E8H3";
        db.execute(
            "INSERT INTO session_handovers (session_id, action_id, source_session, \
             source_harness, items) VALUES ('s', ?1, 'src', 'claude', '[]')",
            [handover],
        )
        .unwrap();
        assert_eq!(
            owed(&db, "s").unwrap(),
            Some(Owed {
                action: handover.parse().unwrap(),
                cause: Cause::HandOver {
                    from: Harness::Claude
                },
            })
        );
        assert_eq!(owed(&db, "src").unwrap(), None);
        // A rewind that continues the agent's own session owes nothing.
        db.execute(
            "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
             cut_run, cut_seq, after_run, files, created_at, catch_up) \
             VALUES ('01JEB6Q9X1Y2Z3A4B5C6D7E8H4', 's', 'p', 'text', '1', 0, '1', \
             '{\"Kept\":{}}', 0, 0)",
            [],
        )
        .unwrap();
        assert_eq!(owed(&db, "s").unwrap(), None);
    }
}
