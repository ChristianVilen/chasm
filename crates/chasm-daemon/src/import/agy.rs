//! The earlier conversation in an Antigravity transcript.
//!
//! A conversation's `transcript_full.jsonl` (else the short one) is one
//! line per step ([`chasm_history::agy`]): the user's prompts, the model's
//! calls with their replies, thinking and tool calls, and a step per tool
//! result, in the order the calls were made. They are rewritten as the ACP
//! messages chasm writes to `agy acp` and the updates it answers with, so a
//! transcript shows as a live run does.
//!
//! A transcript is linear.

use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};

use chasm_history::agy::{Step, ToolCalls, Transcript};
use chasm_model::{Harness, Item};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;

use super::{
    MAX_LINE, Read,
    acp::{Message, frames},
    cap, finish, replay, tail,
};

/// The transcript of agy's conversation `native`, in the store of a session
/// whose files are where `env` says. The store `CHASM_AGY_STORE` names, if
/// set, as for History.
pub(crate) fn transcript(env: &BTreeMap<String, String>, native: &str) -> Option<PathBuf> {
    chasm_history::agy::transcript_in(&chasm_history::agy::brain(&store(env)?, native))
}

/// The store agy keeps its conversations and settings in, for a session
/// whose files are where `env` says: the one `CHASM_AGY_STORE` names, if
/// set, as for History.
pub(crate) fn store(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    match std::env::var_os(chasm_history::agy::STORE_ENV).filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => Some(
            env.get("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from)
                .or_else(chasm_history::home)?
                .join(chasm_history::agy::STORE),
        ),
    }
}

pub(super) fn read(path: &Path) -> Read {
    Ok(from(tail(path)?, Transcript::of(path)))
}

/// What the transcript `reader` reads, written as `transcript`, shows.
pub(super) fn from(mut reader: impl BufRead, transcript: Transcript) -> Option<Vec<Item>> {
    let mut messages: Vec<(Message, Option<i64>)> = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.len() > MAX_LINE {
            continue;
        }
        let Some(step) = Step::decode(&line) else {
            continue;
        };
        let text = |t: &Option<std::borrow::Cow<'_, str>>| {
            t.as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
        };
        let message = if step.is_user_input() {
            match step.user_request().filter(|t| !t.trim().is_empty()) {
                Some(request) => Message::Prompt(super::typed(request).to_owned()),
                None => continue,
            }
        } else if step.is_model_call() {
            let tools = match step.tool_calls(transcript) {
                Some(ToolCalls::Calls(calls)) => calls
                    .into_iter()
                    .map(|c| (c.name, Value::Object(c.args)))
                    .collect(),
                _ => Vec::new(),
            };
            Message::Call {
                thinking: text(&step.thinking),
                reply: text(&step.content),
                tools,
                cancelled: step.status.as_deref() == Some("CANCELED"),
            }
        } else if step.source.as_deref() == Some("MODEL") {
            let failed = step.status.as_deref() == Some("ERROR");
            let output = match (&step.error, &step.content) {
                (Some(error), _) if failed => error.to_string(),
                (_, Some(content)) => content.to_string(),
                _ => String::new(),
            };
            Message::Result {
                output,
                failed,
                raw_output: serde_json::Value::Null,
            }
        } else {
            continue;
        };
        messages.push((message, step.at_ms()));
    }
    let (messages, omitted) = cap(messages, |(m, _)| matches!(m, Message::Prompt(_)));
    finish(
        Harness::Agy,
        replay(Harness::Agy, frames(Harness::Agy, messages)),
        omitted,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ItemBody, ItemStatus, Notice, ToolKind, ToolOutcome};
    use std::io;

    fn lines(steps: &[Value]) -> io::Cursor<Vec<u8>> {
        let mut text = String::new();
        for (i, step) in steps.iter().enumerate() {
            let mut step = step.clone();
            step["step_index"] = json!(i);
            step["created_at"] = json!("2026-01-02T03:04:05Z");
            text.push_str(&step.to_string());
            text.push('\n');
        }
        io::Cursor::new(text.into_bytes())
    }

    fn user(text: &str) -> Value {
        json!({"source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
               "content": text})
    }

    fn model(thinking: &str, reply: &str, tools: Value) -> Value {
        let mut step = json!({"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
                              "model": "m", "thinking": thinking, "content": reply});
        if !tools.is_null() {
            step["tool_calls"] = tools;
        }
        step
    }

    fn output(text: &str) -> Value {
        json!({"source": "MODEL", "type": "GENERIC", "status": "DONE", "content": text})
    }

    fn conversation() -> Vec<Value> {
        vec![
            json!({"source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
                   "content": "context"}),
            user("list the files"),
            model(
                "I should look",
                "",
                json!([{"name": "run_command", "args": {"CommandLine": "ls"}}]),
            ),
            output("one\ntwo"),
            model("", "Two files.", Value::Null),
        ]
    }

    /// A transcript shows as a live run does: the prompt, the thought, the
    /// tool card with its output, the reply, then the note.
    #[test]
    fn a_transcript_shows_as_a_live_run_does() {
        let items = from(lines(&conversation()), Transcript::Full).unwrap();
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
                    harness: Harness::Agy,
                    omitted: 0
                }
            }
        ));
        assert!(items.iter().all(|i| i.id.as_str().starts_with("fork:")));
        assert!(items.iter().all(|i| i.turn.is_none()));
    }

    /// A failed call shows as failed, a call with no result as
    /// interrupted, and several calls take their results in order.
    #[test]
    fn results_follow_their_calls_in_order() {
        let steps = vec![
            user("go"),
            model(
                "",
                "",
                json!([{"name": "run_command", "args": {"CommandLine": "a"}},
                       {"name": "run_command", "args": {"CommandLine": "b"}},
                       {"name": "run_command", "args": {"CommandLine": "c"}}]),
            ),
            output("first"),
            json!({"source": "MODEL", "type": "GENERIC", "status": "ERROR",
                   "error": "second failed"}),
        ];
        let items = from(lines(&steps), Transcript::Full).unwrap();
        let calls: Vec<_> = items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::ToolCall { input, result, .. } => {
                    Some((input["command"].as_str().unwrap(), result.as_ref()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 3, "{items:#?}");
        assert_eq!(calls[0].1.unwrap().preview, "first");
        assert_eq!(calls[1].1.unwrap().outcome, ToolOutcome::Error);
        assert_eq!(calls[1].1.unwrap().preview, "second failed");
        assert!(items.iter().all(|i| i.status != ItemStatus::Streaming));
    }

    /// The transcript is found in the store of the session's profile,
    /// the full one before the short one.
    #[test]
    fn the_transcript_is_found_in_the_profile_s_store() {
        let home = tempfile::tempdir().unwrap();
        let logs = home
            .path()
            .join(".gemini/antigravity-cli/brain/abc/.system_generated/logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("transcript.jsonl"), "").unwrap();
        let env = BTreeMap::from([("HOME".to_owned(), home.path().display().to_string())]);
        if std::env::var_os(chasm_history::agy::STORE_ENV).is_none() {
            assert_eq!(transcript(&env, "abc"), Some(logs.join("transcript.jsonl")));
            std::fs::write(logs.join("transcript_full.jsonl"), "").unwrap();
            assert_eq!(
                transcript(&env, "abc"),
                Some(logs.join("transcript_full.jsonl"))
            );
            assert_eq!(transcript(&env, "other"), None);
        }
    }
}
