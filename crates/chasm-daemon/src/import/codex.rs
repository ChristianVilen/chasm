//! The earlier conversation in a Codex rollout.
//!
//! A rollout (`rollout-<time>-<thread>.jsonl`) keeps, besides what the
//! model saw, one `item_completed` event per thing the thread did: the
//! user's messages, the agent's, its reasoning and its tool calls, each in
//! Codex's own wording. They are rewritten as the app-server's `turn/start`
//! and `item/completed` the mapper reads, so a rollout shows as a live
//! thread does.
//!
//! A rollout is linear. `thread_rolled_back` takes the last turns of the
//! conversation out of it, and what those turns did stays in the file, off
//! the conversation.

use std::io::BufRead;
use std::path::Path;
use std::sync::LazyLock;

use chasm_model::{Harness, Item};
use memchr::memmem;
use serde_json::{Value, json};

use super::{MAX_LINE, Read, Wire, cap, finish, replay, tail};

pub(super) fn read(path: &Path) -> Read {
    Ok(from(tail(path)?))
}

/// What the rollout `reader` reads shows.
pub(super) fn from(mut reader: impl BufRead) -> Option<Vec<Item>> {
    static WANTED: LazyLock<[memmem::Finder<'static>; 3]> = LazyLock::new(|| {
        [
            memmem::Finder::new(br#""item_completed""#),
            memmem::Finder::new(br#""thread_rolled_back""#),
            memmem::Finder::new(br#""turn_aborted""#),
        ]
    });
    let mut turns: Vec<Vec<Message>> = vec![Vec::new()];
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        // Most lines of a rollout are what the model saw and the like.
        if line.len() > MAX_LINE || !WANTED.iter().any(|k| k.find(&line).is_some()) {
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if entry["type"] != "event_msg" {
            continue;
        }
        let payload = &entry["payload"];
        let at_ms = entry["timestamp"]
            .as_str()
            .and_then(chasm_history::adapters::parse_time);
        match payload["type"].as_str() {
            Some("thread_rolled_back") => {
                let n = payload["num_turns"].as_u64().unwrap_or(0) as usize;
                let kept = turns.len().saturating_sub(n).max(1);
                turns.truncate(kept);
            }
            Some("turn_aborted") => {
                if let Some(turn) = turns.last_mut() {
                    turn.push(Message::Aborted);
                }
            }
            Some("item_completed") => {
                let at_ms = payload["completed_at_ms"].as_i64().or(at_ms);
                let item = &payload["item"];
                if item["type"] == "UserMessage" {
                    if texts(&item["content"]).is_empty() {
                        continue;
                    }
                    let text = typed(&item["content"]);
                    turns.push(vec![Message::Prompt {
                        id: item["id"].as_str().unwrap_or_default().to_owned(),
                        turn: payload["turn_id"].as_str().unwrap_or_default().to_owned(),
                        text,
                        at_ms,
                    }]);
                } else if let Some(item) = app_server_item(item) {
                    turns
                        .last_mut()
                        .expect("a first turn")
                        .push(Message::Item { item, at_ms });
                }
            }
            _ => {}
        }
    }
    let messages: Vec<Message> = turns.into_iter().flatten().collect();
    let (messages, omitted) = cap(messages, |m| matches!(m, Message::Prompt { .. }));
    finish(
        Harness::Codex,
        replay(Harness::Codex, frames(messages)),
        omitted,
    )
}

/// Something a rollout says the thread did.
enum Message {
    /// A prompt, which starts a turn.
    Prompt {
        id: String,
        turn: String,
        text: String,
        at_ms: Option<i64>,
    },
    /// An item as the app-server sends it.
    Item { item: Value, at_ms: Option<i64> },
    /// The turn was interrupted.
    Aborted,
}

/// The messages as what chasm wrote and Codex answered in a thread that did
/// them.
fn frames(messages: Vec<Message>) -> Vec<(Wire, Option<i64>)> {
    let mut out = Vec::new();
    // The native ID of the turn open, and whether it was interrupted.
    let mut open: Option<(String, bool)> = None;
    let mut last: Option<i64> = None;
    let close = |open: &mut Option<(String, bool)>, out: &mut Vec<(Wire, Option<i64>)>, at| {
        if let Some((turn, aborted)) = open.take() {
            let status = if aborted { "interrupted" } else { "completed" };
            out.push((
                Wire::Out(json!({"method": "turn/completed",
                    "params": {"turn": {"id": turn, "status": status}}})),
                at,
            ));
        }
    };
    for message in messages {
        match message {
            Message::Prompt {
                id,
                turn,
                text,
                at_ms,
            } => {
                close(&mut open, &mut out, last);
                last = at_ms.or(last);
                out.push((
                    Wire::In(json!({"id": format!("turn-{id}"), "method": "turn/start",
                        "params": {"input": [{"type": "text", "text": text}]}})),
                    last,
                ));
                out.push((
                    Wire::Out(json!({"method": "turn/started",
                        "params": {"turn": {"id": turn}}})),
                    last,
                ));
                open = Some((turn, false));
            }
            Message::Item { item, at_ms } => {
                last = at_ms.or(last);
                out.push((
                    Wire::Out(json!({"method": "item/completed", "params": {"item": item}})),
                    last,
                ));
            }
            Message::Aborted => {
                if let Some((_, aborted)) = &mut open {
                    *aborted = true;
                }
            }
        }
    }
    close(&mut open, &mut out, last);
    out
}

/// The text of a message's content, its text parts joined.
fn texts(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What a chat shows of a prompt's `content`: its texts, without those
/// naming the files of attachments chasm sent, or `[image]` if they were
/// all of it.
fn typed(content: &Value) -> String {
    let texts: Vec<&str> = (content.as_array().into_iter().flatten())
        .filter_map(|part| part["text"].as_str())
        .filter(|t| !chasm_model::is_source_line(t.trim()))
        .collect();
    match texts.join("\n\n") {
        text if text.is_empty() => "[image]".to_owned(),
        text => text,
    }
}

/// Strings, or the `text` of objects, in a list.
fn strings(list: &Value) -> Vec<&str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().or_else(|| v["text"].as_str()))
        .collect()
}

/// A rollout's completed item as the app-server's: Codex's core names its
/// kinds and fields in other words than its app-server. `None` for one
/// that shows nothing: a prompt, a compaction, another agent's work, or an
/// item of a kind chasm doesn't know.
fn app_server_item(item: &Value) -> Option<Value> {
    let id = item["id"].as_str()?;
    let status = || {
        item["status"]
            .as_str()
            .unwrap_or("completed")
            .to_lowercase()
    };
    Some(match item["type"].as_str()? {
        "AgentMessage" => {
            json!({"type": "agentMessage", "id": id, "text": texts(&item["content"])})
        }
        "Reasoning" => {
            let summary = strings(&item["summary_text"]);
            let content = strings(&item["raw_content"]);
            if summary.is_empty() && content.is_empty() {
                return None;
            }
            json!({"type": "reasoning", "id": id, "summary": summary, "content": content})
        }
        "CommandExecution" => json!({
            "type": "commandExecution",
            "id": id,
            "command": command(&item["command"]),
            "cwd": item["cwd"],
            "status": status(),
            "aggregatedOutput": item["aggregated_output"].as_str().unwrap_or_default(),
            "exitCode": item["exit_code"],
        }),
        "FileChange" => {
            let changes: Vec<Value> = item["changes"]
                .as_object()?
                .iter()
                .map(|(path, change)| {
                    let kind = change["type"].as_str().unwrap_or("update");
                    let diff = change["unified_diff"]
                        .as_str()
                        .or(change["content"].as_str());
                    json!({"path": path, "kind": {"type": kind}, "diff": diff.unwrap_or_default()})
                })
                .collect();
            json!({"type": "fileChange", "id": id, "changes": changes, "status": status()})
        }
        "McpToolCall" => json!({
            "type": "mcpToolCall",
            "id": id,
            "server": item["server"],
            "tool": item["tool"],
            "arguments": item["arguments"],
            "status": status(),
            "result": item["result"],
            "error": item["error"],
        }),
        "ImageView" => json!({"type": "imageView", "id": id, "path": item["path"]}),
        "Extension" if item["kind"] == "web.search" => {
            let query = item["query"]
                .as_str()
                .or(item["action"]["query"].as_str())
                .unwrap_or_default();
            json!({"type": "webSearch", "id": id, "query": query})
        }
        _ => return None,
    })
}

/// A command's argv as the one string the app-server sends: a shell's
/// script quoted the way Codex runs it, anything else as it would be typed.
fn command(argv: &Value) -> String {
    let argv = strings(argv);
    let quote = |word: &str| {
        let plain = !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./:@%+=,".contains(&b));
        match plain {
            true => word.to_owned(),
            false => format!("'{}'", word.replace('\'', r"'\''")),
        }
    };
    argv.iter()
        .map(|word| quote(word))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ItemBody, Notice, ToolKind, ToolOutcome};
    use std::io;

    fn entry(kind: &str, payload: Value) -> String {
        let mut payload = payload;
        payload["type"] = json!(kind);
        let mut line = json!({"timestamp": "2026-01-02T03:04:05.000Z", "ordinal": 1,
            "type": "event_msg", "payload": payload})
        .to_string();
        line.push('\n');
        line
    }

    fn done(turn: &str, item: Value) -> String {
        entry(
            "item_completed",
            json!({"thread_id": "T", "turn_id": turn, "item": item,
                   "started_at_ms": 1_767_323_040_000_i64,
                   "completed_at_ms": 1_767_323_045_000_i64}),
        )
    }

    fn prompt(turn: &str, text: &str) -> String {
        done(
            turn,
            json!({"type": "UserMessage", "id": format!("u-{turn}"),
                   "content": [{"type": "text", "text": text, "text_elements": []}]}),
        )
    }

    fn reply(turn: &str, text: &str) -> String {
        done(
            turn,
            json!({"type": "AgentMessage", "id": format!("a-{turn}"),
                   "content": [{"type": "Text", "text": text}]}),
        )
    }

    fn command_run(turn: &str, id: &str, script: &str, output: &str, code: i64) -> String {
        done(
            turn,
            json!({"type": "CommandExecution", "id": id,
                   "command": ["/bin/zsh", "-lc", script], "cwd": "/w",
                   "status": if code == 0 { "completed" } else { "failed" },
                   "aggregated_output": output, "exit_code": code}),
        )
    }

    fn read(lines: &[String]) -> Option<Vec<Item>> {
        from(io::Cursor::new(lines.concat().into_bytes()))
    }

    /// A prompt chasm sent with attachments shows without the lines naming
    /// their files.
    #[test]
    fn a_prompt_shows_without_its_attachments_files() {
        let (source, note) = super::super::tests::sent_note();
        let sent = |turn: &str, texts: &[&str]| {
            let mut content: Vec<Value> = (texts.iter())
                .map(|t| json!({"type": "text", "text": t, "text_elements": []}))
                .collect();
            content.insert(
                1,
                json!({"type": "image", "image_url": "data:image/png;base64,iVBORw=="}),
            );
            done(
                turn,
                json!({"type": "UserMessage", "id": format!("u-{turn}"), "content": content}),
            )
        };
        let typed = format!("why\n\n{source}");
        let paste = source.replace("[Image", "[Pasted text");
        let items = read(&[
            sent("t1", &[&source, &note]),
            reply("t1", "ok"),
            sent("t2", &[&source]),
            reply("t2", "ok"),
            prompt("t3", &typed),
            reply("t3", "ok"),
            sent("t4", &[&paste, "pasted", &source, "fix"]),
            reply("t4", "ok"),
        ])
        .unwrap();
        assert_eq!(
            super::super::tests::prompts(&items),
            [note.as_str(), "[image]", &typed, "pasted\n\nfix"]
        );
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

    /// A rollout shows as a live thread does: prompts, tool cards with
    /// their output, replies, then the note.
    #[test]
    fn a_rollout_shows_as_a_live_thread_does() {
        let items = read(&[
            entry("task_started", json!({"turn_id": "t1"})),
            prompt("t1", "list the files"),
            command_run("t1", "c1", "ls -la 'a b'", "one\ntwo", 0),
            reply("t1", "Two files."),
            entry("task_complete", json!({"turn_id": "t1"})),
            prompt("t2", "and the tests"),
            command_run("t2", "c2", "cargo test", "boom", 101),
        ])
        .unwrap();
        assert_eq!(
            texts_of(&items),
            [
                "user: list the files",
                "agent: Two files.",
                "user: and the tests",
                "note"
            ]
        );
        let tools: Vec<_> = items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::ToolCall {
                    tool,
                    input,
                    result: Some(result),
                    ..
                } => Some((*tool, input["command"].as_str().unwrap().to_owned(), result)),
                _ => None,
            })
            .collect();
        assert_eq!(tools.len(), 2, "{items:#?}");
        assert_eq!(tools[0].0, ToolKind::Bash);
        // The script, not the shell around it.
        assert_eq!(tools[0].1, "ls -la 'a b'");
        assert_eq!(tools[0].2.outcome, ToolOutcome::Success);
        assert_eq!(tools[0].2.preview, "one\ntwo");
        assert_eq!(tools[1].2.outcome, ToolOutcome::Error);
        assert_eq!(tools[1].2.exit_code, Some(101));
        assert!(items.iter().all(|i| i.id.as_str().starts_with("fork:")));
        assert!(items.iter().all(|i| i.turn.is_none()));
        assert_eq!(items[0].at_ms, 1_767_323_045_000);
        assert!(matches!(
            items.last().unwrap().body,
            ItemBody::Notice {
                notice: Notice::Imported {
                    harness: Harness::Codex,
                    omitted: 0
                }
            }
        ));
    }

    /// Edits keep their diff, a written file shows as a write, and a web
    /// search as one; what shows nothing stays out.
    #[test]
    fn edits_searches_and_other_items() {
        let items = read(&[
            prompt("t1", "tidy up"),
            done(
                "t1",
                json!({"type": "FileChange", "id": "f1", "status": "completed",
                       "changes": {"/w/a.rs": {"type": "update", "move_path": null,
                           "unified_diff": "@@ -1 +1 @@\n-x\n+y\n"}}}),
            ),
            done(
                "t1",
                json!({"type": "FileChange", "id": "f2", "status": "completed",
                       "changes": {"/w/b.rs": {"type": "add", "content": "new\n"}}}),
            ),
            done(
                "t1",
                json!({"type": "Extension", "kind": "web.search", "id": "w1",
                       "query": "zebra parser", "results": []}),
            ),
            done("t1", json!({"type": "ContextCompaction", "id": "k1"})),
            done(
                "t1",
                json!({"type": "Reasoning", "id": "r1",
                              "summary_text": [], "raw_content": []}),
            ),
            done(
                "t1",
                json!({"type": "Reasoning", "id": "r2",
                              "summary_text": ["Weighing it"], "raw_content": []}),
            ),
        ])
        .unwrap();
        let kinds: Vec<_> = items
            .iter()
            .map(|i| match &i.body {
                ItemBody::UserMessage { .. } => "user".to_owned(),
                ItemBody::ToolCall { tool, .. } => format!("{tool:?}"),
                ItemBody::Reasoning { text } => format!("thought: {text}"),
                ItemBody::Notice { .. } => "note".to_owned(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "user",
                "Edit",
                "Write",
                "WebSearch",
                "thought: Weighing it",
                "note"
            ]
        );
        let ItemBody::ToolCall {
            result: Some(result),
            ..
        } = &items[1].body
        else {
            panic!("{:?}", items[1]);
        };
        assert_eq!(result.patch.len(), 1, "{result:?}");
    }

    /// A rollback leaves what it took out of the conversation in the file.
    #[test]
    fn a_rolled_back_turn_isn_t_the_conversation() {
        let items = read(&[
            prompt("t1", "kept"),
            reply("t1", "kept reply"),
            prompt("t2", "dropped"),
            reply("t2", "dropped reply"),
            entry("thread_rolled_back", json!({"num_turns": 1})),
            prompt("t3", "again"),
        ])
        .unwrap();
        assert_eq!(
            texts_of(&items),
            ["user: kept", "agent: kept reply", "user: again", "note"]
        );
    }

    /// An interrupted turn shows interrupted, and nothing but a prompt and
    /// the model's own context shows nothing at all.
    #[test]
    fn an_aborted_turn_and_a_rollout_without_items() {
        let items = read(&[
            prompt("t1", "stop"),
            command_run("t1", "c1", "sleep 9", "", 0),
            entry("turn_aborted", json!({"turn_id": "t1"})),
        ])
        .unwrap();
        assert!(
            items
                .iter()
                .all(|i| i.status != chasm_model::ItemStatus::Streaming)
        );
        assert!(read(&[entry("task_started", json!({"turn_id": "t1"}))]).is_none());
        assert!(read(&[]).is_none());
    }

    /// A long rollout shows its last messages from a prompt on, and the
    /// note counts the prompts left out.
    #[test]
    fn a_long_rollout_is_cut_at_a_prompt() {
        let lines: Vec<String> = (0..super::super::MAX_ENTRIES + 7)
            .map(|n| prompt(&format!("t{n}"), &format!("prompt {n}")))
            .collect();
        let items = read(&lines).unwrap();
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
        assert_eq!(*omitted, 7);
        let ItemBody::UserMessage { text, .. } = &items[0].body else {
            panic!()
        };
        assert_eq!(text, "prompt 7");
    }

    #[test]
    fn a_rollout_is_read_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        std::fs::write(&path, [prompt("t1", "hi"), reply("t1", "hello")].concat()).unwrap();
        assert_eq!(texts_of(&super::read(&path).unwrap().unwrap()).len(), 3);
    }

    #[test]
    fn a_command_is_the_line_codex_ran() {
        assert_eq!(
            command(&json!(["/bin/zsh", "-lc", "echo 'hi' && ls"])),
            r#"/bin/zsh -lc 'echo '\''hi'\'' && ls'"#
        );
        assert_eq!(command(&json!(["ls", "-la"])), "ls -la");
    }
}
