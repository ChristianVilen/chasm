//! The earlier conversation in a Pi session file.
//!
//! A session file (`<time>_<id>.jsonl`) is a tree of entries, each with an
//! `id` and the `parentId` it follows; Pi continues from the last entry, so
//! the conversation is the chain from it back. A `message` entry is a user
//! prompt, an assistant message (text, thinking and tool calls) or a tool's
//! result. They are rewritten as the commands chasm writes to `pi --mode
//! rpc` and the events it answers with, so a file shows as a live run does.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::Path;

use chasm_model::{Harness, Item};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{MAX_LINE, Read, Wire, cap, finish, replay, tail};

pub(super) fn read(path: &Path) -> Read {
    Ok(from(tail(path)?))
}

/// An entry's place in the tree, which a line too long to keep still has.
#[derive(Deserialize)]
struct Head {
    id: Option<String>,
    #[serde(rename = "parentId")]
    parent: Option<String>,
}

/// What the session file `reader` reads shows.
pub(super) fn from(mut reader: impl BufRead) -> Option<Vec<Item>> {
    let mut entries: Vec<(Head, Option<Value>)> = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(head) = serde_json::from_slice::<Head>(&line) else {
            continue;
        };
        if head.id.is_none() {
            continue;
        }
        // A message too long to keep is a gap in the conversation, not the
        // end of it.
        let entry = (line.len() <= MAX_LINE)
            .then(|| serde_json::from_slice::<Value>(&line).ok())
            .flatten();
        entries.push((head, entry));
    }
    let shown = last_branch(&entries);
    let messages: Vec<&Value> = entries
        .iter()
        .enumerate()
        .filter(|(i, _)| shown.contains(i))
        .filter_map(|(_, (_, entry))| entry.as_ref())
        .filter(|e| is_message(e))
        .collect();
    let (messages, omitted) = cap(messages, |e| role(e) == "user");
    finish(Harness::Pi, replay(Harness::Pi, frames(&messages)), omitted)
}

fn role(entry: &Value) -> &str {
    entry["message"]["role"].as_str().unwrap_or_default()
}

/// A prompt, an assistant message or a tool's result, as opposed to Pi's
/// system prompt and the entries that record its settings.
fn is_message(entry: &Value) -> bool {
    entry["type"] == "message" && matches!(role(entry), "user" | "assistant" | "toolResult")
}

/// The indexes of the entries on the file's last branch, from its last
/// entry back.
fn last_branch(entries: &[(Head, Option<Value>)]) -> HashSet<usize> {
    let by_id: HashMap<&str, usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, (head, _))| Some((head.id.as_deref()?, i)))
        .collect();
    let mut branch = HashSet::new();
    let Some(mut at) = entries.len().checked_sub(1) else {
        return branch;
    };
    while branch.insert(at) {
        match entries[at].0.parent.as_deref().and_then(|p| by_id.get(p)) {
            Some(&next) => at = next,
            None => break,
        }
    }
    branch
}

/// The text of a message's content, which is a string or a list of parts.
fn text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        _ => content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// The messages as what chasm wrote to Pi and Pi answered in a run that
/// did them.
fn frames(messages: &[&Value]) -> Vec<(Wire, Option<i64>)> {
    let mut out = Vec::new();
    let mut running = false;
    let mut prompts = 0;
    let settle = |running: &mut bool, out: &mut Vec<(Wire, Option<i64>)>, at| {
        if std::mem::take(running) {
            out.push((Wire::Out(json!({"type": "agent_settled"})), at));
        }
    };
    let mut last = None;
    for entry in messages {
        let at = entry["timestamp"]
            .as_str()
            .and_then(chasm_history::adapters::parse_time)
            .or(last);
        let message = &entry["message"];
        match role(entry) {
            "user" => {
                settle(&mut running, &mut out, last);
                prompts += 1;
                let id = format!("prompt-{prompts}");
                out.push((
                    Wire::In(json!({"id": id, "type": "prompt",
                            "message": super::typed(&text(&message["content"]))})),
                    at,
                ));
                out.push((
                    Wire::Out(json!({"type": "response", "id": id, "command": "prompt",
                        "success": true})),
                    at,
                ));
                out.push((Wire::Out(json!({"type": "agent_start"})), at));
                running = true;
            }
            "assistant" => {
                out.push((
                    Wire::Out(json!({"type": "message_start", "message": {"role": "assistant"}})),
                    at,
                ));
                let blocks = message["content"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                for (index, block) in blocks.iter().enumerate() {
                    let (kind, content) = match block["type"].as_str() {
                        Some("text") => ("text_end", &block["text"]),
                        Some("thinking") => ("thinking_end", &block["thinking"]),
                        _ => continue,
                    };
                    out.push((
                        Wire::Out(json!({"type": "message_update", "assistantMessageEvent": {
                            "type": kind, "contentIndex": index, "content": content}})),
                        at,
                    ));
                }
                // The message without its content, which the events above
                // carried.
                let mut ended = message.clone();
                ended["content"] = json!([]);
                out.push((
                    Wire::Out(json!({"type": "message_end", "message": ended})),
                    at,
                ));
                for block in blocks.iter().filter(|b| b["type"] == "toolCall") {
                    out.push((
                        Wire::Out(json!({"type": "tool_execution_start",
                            "toolCallId": block["id"], "toolName": block["name"],
                            "args": block["arguments"]})),
                        at,
                    ));
                }
            }
            _ => out.push((
                Wire::Out(json!({"type": "tool_execution_end",
                    "toolCallId": message["toolCallId"], "toolName": message["toolName"],
                    "isError": message["isError"],
                    "result": {"content": message["content"]}})),
                at,
            )),
        }
        last = at;
    }
    settle(&mut running, &mut out, last);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ItemBody, ItemStatus, Notice, ToolKind, ToolOutcome};
    use std::io;

    fn lines(entries: &[Value]) -> io::Cursor<Vec<u8>> {
        let mut text = String::new();
        for e in entries {
            text.push_str(&e.to_string());
            text.push('\n');
        }
        io::Cursor::new(text.into_bytes())
    }

    fn header() -> Value {
        json!({"type": "session", "version": 3, "id": "S", "cwd": "/w",
               "timestamp": "2026-01-02T03:04:00.000Z"})
    }

    fn entry(id: &str, parent: Option<&str>, message: Value) -> Value {
        json!({"type": "message", "id": id, "parentId": parent,
               "timestamp": "2026-01-02T03:04:05.000Z", "message": message})
    }

    fn user(id: &str, parent: Option<&str>, text: &str) -> Value {
        entry(
            id,
            parent,
            json!({"role": "user", "content": [{"type": "text", "text": text}]}),
        )
    }

    fn assistant(id: &str, parent: &str, content: Value) -> Value {
        entry(
            id,
            Some(parent),
            json!({"role": "assistant", "content": content, "provider": "p", "model": "m",
                   "stopReason": "stop"}),
        )
    }

    fn result(id: &str, parent: &str, call: &str, text: &str, error: bool) -> Value {
        entry(
            id,
            Some(parent),
            json!({"role": "toolResult", "toolCallId": call, "toolName": "bash",
                   "content": [{"type": "text", "text": text}], "isError": error}),
        )
    }

    fn conversation() -> Vec<Value> {
        vec![
            header(),
            json!({"type": "model_change", "id": "m0", "parentId": null,
                   "provider": "p", "modelId": "m"}),
            entry(
                "s0",
                Some("m0"),
                json!({"role": "system", "content": "the system prompt"}),
            ),
            user("u1", Some("s0"), "list the files"),
            assistant(
                "a1",
                "u1",
                json!([{"type": "thinking", "thinking": "I should look"},
                       {"type": "toolCall", "id": "t1", "name": "bash",
                        "arguments": {"command": "ls"}}]),
            ),
            result("r1", "a1", "t1", "one\ntwo", false),
            assistant("a2", "r1", json!([{"type": "text", "text": "Two files."}])),
        ]
    }

    fn texts_of(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::UserMessage { text, .. } => Some(format!("user: {text}")),
                ItemBody::AssistantText { text, .. } => Some(format!("agent: {text}")),
                ItemBody::Notice {
                    notice: Notice::Imported { .. },
                } => Some("note".to_owned()),
                _ => None,
            })
            .collect()
    }

    /// A prompt chasm sent with attachments, which Pi keeps as one text,
    /// shows without the lines naming their files before it.
    #[test]
    fn a_prompt_shows_without_its_attachments_files() {
        let (source, note) = super::super::tests::sent_note();
        let typed = format!("why\n\n{source}");
        let items = from(lines(&[
            header(),
            user("u1", None, &format!("{source}\n\n{source}\n\n{note}")),
            user("u2", Some("u1"), &source),
            user("u3", Some("u2"), &typed),
        ]))
        .unwrap();
        assert_eq!(
            super::super::tests::prompts(&items),
            [note.as_str(), "[image]", &typed]
        );
    }

    /// A session file shows as a live run does: the prompt, the thought,
    /// the tool card with its output, the reply, then the note.
    #[test]
    fn a_session_file_shows_as_a_live_run_does() {
        let items = from(lines(&conversation())).unwrap();
        let bodies: Vec<_> = items.iter().map(|i| &i.body).collect();
        assert_eq!(bodies.len(), 5, "{bodies:#?}");
        assert!(matches!(
            bodies[0],
            ItemBody::UserMessage { text, .. } if text == "list the files"
        ));
        assert!(matches!(
            bodies[1],
            ItemBody::Reasoning { text } if text == "I should look"
        ));
        let ItemBody::ToolCall {
            tool,
            input,
            result: Some(result),
            ..
        } = bodies[2]
        else {
            panic!("{:?}", bodies[2]);
        };
        assert_eq!(*tool, ToolKind::Bash);
        assert_eq!(input["command"], "ls");
        assert_eq!(result.outcome, ToolOutcome::Success);
        assert_eq!(result.preview, "one\ntwo");
        assert!(matches!(
            bodies[3],
            ItemBody::AssistantText { text, .. } if text == "Two files."
        ));
        assert!(matches!(
            bodies[4],
            ItemBody::Notice {
                notice: Notice::Imported {
                    harness: Harness::Pi,
                    omitted: 0
                }
            }
        ));
        assert!(items.iter().all(|i| i.id.as_str().starts_with("fork:")));
        assert!(items.iter().all(|i| i.turn.is_none()));
        assert_eq!(items[0].at_ms, 1_767_323_045_000);
    }

    /// Pi continues from the file's last entry, so a branch it left stays
    /// in the file but isn't the conversation.
    #[test]
    fn only_the_last_branch_shows() {
        let mut entries = conversation();
        entries.push(user("u2", Some("a2"), "dropped prompt"));
        entries.push(assistant(
            "a3",
            "u2",
            json!([{"type": "text", "text": "dropped reply"}]),
        ));
        entries.push(user("u3", Some("a2"), "kept prompt"));
        let items = from(lines(&entries)).unwrap();
        assert_eq!(
            texts_of(&items),
            [
                "user: list the files",
                "agent: Two files.",
                "user: kept prompt",
                "note"
            ]
        );
    }

    /// A message too long to keep is a gap, not the end of the
    /// conversation, and Pi's own entries show nothing.
    #[test]
    fn a_message_too_long_to_keep_is_a_gap() {
        let mut entries = conversation();
        entries[5] = result("r1", "a1", "t1", &"x".repeat(MAX_LINE), false);
        let items = from(lines(&entries)).unwrap();
        assert_eq!(
            texts_of(&items),
            ["user: list the files", "agent: Two files.", "note"]
        );
        assert!(from(lines(&[header()])).is_none());
    }

    /// A call without a result shows interrupted, not running; a failed
    /// one as failed.
    #[test]
    fn unfinished_and_failed_calls() {
        let mut entries = conversation();
        entries.truncate(5);
        let items = from(lines(&entries)).unwrap();
        assert!(items.iter().all(|i| i.status != ItemStatus::Streaming));
        let mut entries = conversation();
        entries[5] = result("r1", "a1", "t1", "no such file", true);
        let items = from(lines(&entries)).unwrap();
        let ItemBody::ToolCall {
            result: Some(result),
            ..
        } = &items[2].body
        else {
            panic!("{:?}", items[2]);
        };
        assert_eq!(result.outcome, ToolOutcome::Error);
    }

    /// A long file shows its last messages from a prompt on, and the note
    /// counts the prompts left out.
    #[test]
    fn a_long_file_is_cut_at_a_prompt() {
        let mut entries = vec![header()];
        let mut parent: Option<String> = None;
        for n in 0..super::super::MAX_ENTRIES + 4 {
            let id = format!("u{n}");
            entries.push(user(&id, parent.as_deref(), &format!("prompt {n}")));
            parent = Some(id);
        }
        let items = from(lines(&entries)).unwrap();
        let Some(Item {
            body:
                ItemBody::Notice {
                    notice: Notice::Imported { omitted, .. },
                },
            ..
        }) = items.last()
        else {
            panic!("no note");
        };
        assert_eq!(*omitted, 4);
        let ItemBody::UserMessage { text, .. } = &items[0].body else {
            panic!()
        };
        assert_eq!(text, "prompt 4");
    }

    #[test]
    fn a_session_file_is_read_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1_S.jsonl");
        let text: String = conversation().iter().map(|e| format!("{e}\n")).collect();
        std::fs::write(&path, text).unwrap();
        assert_eq!(super::read(&path).unwrap().unwrap().len(), 5);
    }
}
