//! Take the earlier conversation once, before ACP attaches without replay.
use chasm_history::opencode::{blocks, open};
use chasm_model::Harness;
use std::{io, path::Path};

use super::{
    MAX_BYTES, MAX_LINE, Read,
    acp::{Message, frames},
    cap, finish, replay, typed,
};

pub(super) fn read(path: &Path, id: &str) -> Read {
    if !path.is_file() || !chasm_opencode::valid_id(id) {
        return Ok(None);
    }
    let db = open(path).map_err(io::Error::other)?;
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    let root: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id=?1 AND parent_id IS NULL)",
            [id],
            |r| r.get(0),
        )
        .map_err(io::Error::other)?;
    if !root {
        return Ok(None);
    }
    let mut history = Vec::new();
    blocks(&tx, id, MAX_BYTES, MAX_LINE, |b| history.push(b)).map_err(io::Error::other)?;
    history.reverse();
    drop(tx);
    let (blocks, omitted) = cap(history, |b| b.kind == "user");
    let mut messages = Vec::new();
    for block in blocks {
        let data = block.data;
        let at = Some(block.at);
        let mut thinking = None;
        let mut reply = None;
        let mut tools = Vec::new();
        let mut result = None;
        let text = data["text"].as_str().filter(|s| !s.trim().is_empty());
        match block.kind.as_str() {
            "user" => {
                if let Some(text) = text {
                    messages.push((Message::Prompt(typed(text).to_owned()), at));
                }
                continue;
            }
            "text" => reply = text.map(str::to_owned),
            "reasoning" => thinking = text.map(str::to_owned),
            "tool" => {
                let Some(name) = data["name"].as_str() else {
                    continue;
                };
                let state = &data["state"];
                let failed = state["status"] == "error";
                tools.push((name.to_owned(), state["input"].clone()));
                let mut output = state["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if failed && output.is_empty() {
                    output = state["error"]["message"]
                        .as_str()
                        .unwrap_or("Tool failed")
                        .to_owned();
                }
                result = Some(Message::Result {
                    output,
                    failed,
                    raw_output: serde_json::json!({
                        "metadata": state["metadata"],
                        "error": state["error"]["message"],
                    }),
                });
            }
            _ => continue,
        }
        messages.push((
            Message::Call {
                thinking,
                reply,
                tools,
                cancelled: false,
            },
            at,
        ));
        if let Some(result) = result {
            messages.push((result, at))
        }
    }
    Ok(finish(
        Harness::OpenCode,
        replay(Harness::OpenCode, frames(Harness::OpenCode, messages)),
        omitted,
    ))
}

#[test]
fn resume_replays_only_the_snapshot_before_the_import_note() {
    use chasm_model::{ItemBody, Notice, ToolKind, ToolOutcome};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("opencode.db");
    assert!(read(&path, "ses_main").unwrap().is_none());
    let db = rusqlite::Connection::open(&path).unwrap();
    assert!(read(&path, "ses_main").is_err());
    db.execute_batch(include_str!("../../../chasm-history/fixtures/opencode.sql"))
        .unwrap();
    assert!(read(&path, "ses_child").unwrap().is_none());
    let items = read(&path, "ses_main").unwrap().unwrap();
    db.execute_batch(
        "INSERT INTO session_message VALUES ('live','ses_main','user',5,60,'{\"text\":\"later\"}')",
    )
    .unwrap();
    let bodies = items.iter().map(|i| &i.body).collect::<Vec<_>>();
    assert!(
        matches!(bodies[0],ItemBody::UserMessage{text,..} if text=="Show colors"),
        "{bodies:?}"
    );
    assert!(matches!(bodies[1],ItemBody::Reasoning{text} if text=="thoughtonly"));
    assert!(
        matches!(bodies[2],ItemBody::ToolCall{tool:ToolKind::Bash,result:Some(result),..} if result.preview=="outputonly"),
        "{bodies:?}"
    );
    assert!(matches!(
        bodies.last(),
        Some(ItemBody::Notice {
            notice: Notice::Imported {
                harness: Harness::OpenCode,
                omitted: 0
            }
        })
    ));
    assert!(
        matches!(bodies[3],ItemBody::AssistantText{text,..} if text=="Started."),
        "{bodies:?}"
    );
    assert!(matches!(bodies[4],ItemBody::AssistantText{text,..} if text=="Finished."));
    assert!(
        matches!(bodies[5], ItemBody::ToolCall { input, result: Some(result), .. }
        if input["file_path"] == "missing" && result.outcome == ToolOutcome::Error
            && result.preview == "File unavailable"),
        "{bodies:?}"
    );
    assert_eq!(bodies.len(), 7);
    assert!(
        matches!(bodies[2],ItemBody::ToolCall{input,..} if input["background"]==true && input["shellID"]=="sh_123")
    );
    let text = serde_json::to_string(&items).unwrap();
    for once in ["Started.", "Finished.", "Show colors"] {
        assert_eq!(text.matches(once).count(), 1, "{bodies:?}");
    }
    for absent in [
        "later",
        "wakeonly",
        "childonly",
        "runningonly",
        "queuedonly",
    ] {
        assert!(!text.contains(absent));
    }
}

#[test]
fn resume_preserves_native_tool_details_and_exit_status() {
    use chasm_model::{ItemBody, ToolOutcome};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("opencode.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("../../../chasm-history/fixtures/opencode.sql"))
        .unwrap();
    db.execute_batch(r#"
        INSERT INTO session_part VALUES
        ('ses_main','b',5,'{"type":"tool","name":"read","state":{"status":"completed","input":{"path":"smoke.txt"}}}'),
        ('ses_main','b',6,'{"type":"tool","name":"patch","state":{"status":"completed","input":{"patchText":"*** Begin Patch\n*** Add File: smoke.txt\n+sample\n*** End Patch\n"}}}'),
        ('ses_main','b',7,'{"type":"tool","name":"shell","state":{"status":"error","input":{"command":"touch denied-marker.txt"},"error":{"type":"aborted","message":"The user declined this tool call"}}}'),
        ('ses_main','b',8,'{"type":"tool","name":"shell","state":{"status":"completed","input":{"command":"exit 7"},"metadata":{"status":"completed","exit":7},"content":[{"type":"text","text":"Exit code: 7"}]}}');
    "#).unwrap();
    let items = read(&path, "ses_main").unwrap().unwrap();
    let call = |field: &str, value: &str| {
        items
            .iter()
            .find_map(|i| match &i.body {
                ItemBody::ToolCall {
                    input,
                    result: Some(result),
                    ..
                } if input[field] == value => Some((input, result)),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(call("path", "smoke.txt").0["file_path"], "smoke.txt");
    let patch = call(
        "patchText",
        "*** Begin Patch\n*** Add File: smoke.txt\n+sample\n*** End Patch\n",
    )
    .0;
    assert_eq!(patch["file_path"], "smoke.txt");
    assert!(items.iter().any(|i| matches!(
        &i.body,
        ItemBody::ToolCall { tool: chasm_model::ToolKind::Edit, name, result: Some(result), .. }
            if name == "patch" && result.outcome == ToolOutcome::Success
    )));
    let denied = call("command", "touch denied-marker.txt").1;
    assert!(chasm_opencode::permission_denied(denied));
    let failed = call("command", "exit 7").1;
    assert_eq!(failed.outcome, ToolOutcome::Error);
    assert_eq!(failed.exit_code, Some(7));
    assert_eq!(failed.preview, "Exit code: 7");
}
