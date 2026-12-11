use std::fs;

use serde_json::json;

use super::*;

const FULL: &str = include_str!("../../fixtures/agy/transcript_full.jsonl");
const SHORT: &str = include_str!("../../fixtures/agy/transcript.jsonl");

fn line(text: &str, step: usize) -> &str {
    text.lines().nth(step).unwrap()
}

fn calls(text: &str, step: usize, transcript: Transcript) -> Vec<ToolCall> {
    match Step::decode(line(text, step).as_bytes())
        .unwrap()
        .tool_calls(transcript)
    {
        Some(ToolCalls::Calls(calls)) => calls,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_model_call_reports_its_model_and_tokens() {
    let step = Step::decode(line(FULL, 1).as_bytes()).unwrap();
    assert!(step.is_model_call());
    assert_eq!(step.step_index(), Some(1));
    assert_eq!(step.at_ms(), Some(1_796_549_108_000));
    assert_eq!(
        step.model_call(),
        Some(ModelCall {
            step: Some(1),
            model: Some("gemini-4-neon-medium".into()),
            input_tokens: Some(4952),
            cache_read_tokens: Some(8630),
            output_tokens: Some(319),
        })
    );
    let user = Step::decode(line(FULL, 0).as_bytes()).unwrap();
    assert!(user.is_user_input());
    assert_eq!(
        user.user_request(),
        Some("\nReview the uncommitted changes.\n")
    );
    assert_eq!(user.model_call(), None);
    let error = Step::decode(line(FULL, 4).as_bytes()).unwrap();
    assert_eq!(error.kind.as_deref(), Some("ERROR_MESSAGE"));
    assert!(error.error.unwrap().starts_with("API error"));
}

#[test]
fn both_transcripts_give_the_same_arguments() {
    let full = calls(FULL, 1, Transcript::Full);
    assert_eq!(full, calls(SHORT, 1, Transcript::Short));
    assert_eq!(full[0].name, "run_command");
    assert_eq!(
        full[0].args["CommandLine"],
        json!("git status --short && echo \"---WORKTREE---\"")
    );
    assert_eq!(full[0].args["WaitMsBeforeAsync"], json!(5000));
    let short = calls(SHORT, 3, Transcript::Short);
    assert_eq!(short[0].args["IsSkillFile"], json!(false));
    assert_eq!(short[0].args["AbsolutePath"], json!("/work/src/lib.rs"));
}

#[test]
fn a_full_transcripts_string_arguments_are_kept_as_they_are() {
    // A value that reads as JSON is still the string the model wrote.
    let l = line(FULL, 1).replace("Check git status in workspaces", "\\\"5000\\\"");
    let step = Step::decode(l.as_bytes()).unwrap();
    let Some(ToolCalls::Calls(calls)) = step.tool_calls(Transcript::Full) else {
        panic!()
    };
    assert_eq!(calls[0].args["toolSummary"], json!("\"5000\""));
}

#[test]
fn a_cut_argument_is_the_text_it_starts_with_the_marker() {
    let short = calls(SHORT, 3, Transcript::Short);
    assert_eq!(
        short[1].args["Message"],
        json!(
            "### Findings\n\n1. **Major**: the cache is keyed by directory only.\n\n2. **Mi\n<truncated 49 bytes>"
        )
    );
    assert_eq!(
        short[1].args["Recipient"],
        json!("00000000-0000-4000-8000-000000000001")
    );
    // Cut inside an escape.
    assert_eq!(
        decode_arg(json!("\"a\\nb\\\n<truncated 3 bytes>")),
        json!("a\nb\n<truncated 3 bytes>")
    );
    // Not JSON and not cut: left alone.
    assert_eq!(decode_arg(json!("[{\"a\":")), json!("[{\"a\":"));
}

/// Older agy builds wrote `step_index` and token counts as strings.
#[test]
fn counts_written_as_strings_read() {
    let l = line(SHORT, 5)
        .replace(r#""step_index":5"#, r#""step_index":"5""#)
        .replace(r#""input_tokens":1210"#, r#""input_tokens":"1210""#)
        .replace(r#""output_tokens":88"#, r#""output_tokens":"88""#);
    let step = Step::decode(l.as_bytes()).unwrap();
    assert_eq!(step.step_index(), Some(5));
    let call = step.model_call().unwrap();
    assert_eq!(call.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(
        (
            call.input_tokens,
            call.cache_read_tokens,
            call.output_tokens
        ),
        (Some(1210), Some(15970), Some(88))
    );
    // A count of another shape costs that count alone.
    let l = line(SHORT, 5).replace(r#""output_tokens":88"#, r#""output_tokens":{"n":88}"#);
    let call = Step::decode(l.as_bytes()).unwrap().model_call().unwrap();
    assert_eq!((call.input_tokens, call.output_tokens), (Some(1210), None));
}

/// Older agy builds wrote `tool_calls` as one Python-repr string.
#[test]
fn tool_calls_written_as_one_string_keep_their_names() {
    let repr = "[{'name': 'view_file', 'args': {'AbsolutePath': '\"/work/src/lib.rs\"'}}, \
                {'name': 'send_message', 'args': {'Message': '\"### Findings\\n\\n1. **Mi\\n<truncated 49 bytes>'}}]";
    let mut v: Value = serde_json::from_str(line(SHORT, 3)).unwrap();
    v["tool_calls"] = json!(repr);
    let l = v.to_string();
    let step = Step::decode(l.as_bytes()).unwrap();
    let calls = step.tool_calls(Transcript::Short).unwrap();
    assert_eq!(calls, ToolCalls::Text(repr.into()));
    assert_eq!(calls.names(), ["view_file", "send_message"]);
    assert_eq!(step.model_call().unwrap().output_tokens, Some(149));
}

#[test]
fn the_latest_call_is_read_on_as_the_transcript_grows() {
    let tmp = tempfile::tempdir().unwrap();
    let brain = tmp.path().join("brain/c1");
    let logs = brain.join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    let mut latest = LatestCall::default();
    assert_eq!(latest.read(&brain).unwrap(), None);

    // The short transcript until the full one is there.
    fs::write(logs.join("transcript.jsonl"), SHORT).unwrap();
    assert_eq!(latest.read(&brain).unwrap().unwrap().step, Some(5));

    let lines: Vec<&str> = FULL.lines().collect();
    let full = logs.join("transcript_full.jsonl");
    fs::write(&full, format!("{}\n", lines[..3].join("\n"))).unwrap();
    assert_eq!(latest.read(&brain).unwrap().unwrap().step, Some(1));

    // A line still being written waits for its end.
    let rest = format!("{}\n", lines[3..].join("\n"));
    let (part, end) = rest.split_at(40);
    let mut f = fs::OpenOptions::new().append(true).open(&full).unwrap();
    std::io::Write::write_all(&mut f, part.as_bytes()).unwrap();
    assert_eq!(latest.read(&brain).unwrap().unwrap().step, Some(1));
    // Not read again while it stays unfinished.
    let offset = latest.tail.offset;
    assert_eq!(latest.read(&brain).unwrap().unwrap().step, Some(1));
    assert_eq!(
        latest.tail.stat.map(|s| s.2),
        Some(offset + part.len() as u64)
    );
    std::io::Write::write_all(&mut f, end.as_bytes()).unwrap();
    let call = latest.read(&brain).unwrap().unwrap().clone();
    assert_eq!(call.step, Some(5));
    assert_eq!(call.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(latest.read(&brain).unwrap(), Some(&call));

    // Replaced by a shorter one.
    fs::write(&full, format!("{}\n", lines[1])).unwrap();
    assert_eq!(latest.read(&brain).unwrap().unwrap().step, Some(1));
}

#[test]
fn listed_conversations_have_a_database() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(listed(tmp.path()), None);
    let convs = tmp.path().join("conversations");
    fs::create_dir_all(&convs).unwrap();
    for f in ["a.db", "a.db-wal", "b.pb", "c.txt"] {
        fs::write(convs.join(f), "").unwrap();
    }
    let mut got: Vec<String> = listed(tmp.path()).unwrap().into_iter().collect();
    got.sort();
    assert_eq!(got, ["a", "b"]);
}

#[test]
fn metadata_reads_titles_and_directories() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(metadata(tmp.path(), None), None);
    let conn = rusqlite::Connection::open(tmp.path().join("conversation_summaries.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE conversation_summaries (conversation_id TEXT, title TEXT, \
           workspace_uris TEXT, nesting_depth INTEGER);
         INSERT INTO conversation_summaries VALUES
           ('a', 'Review', '[\"file:///w/a%20b\"]', 0),
           ('b', ' ', NULL, 0),
           ('c', 'Child', '[]', 1);",
    )
    .unwrap();
    drop(conn);
    let a = Metadata {
        native_id: "a".into(),
        title: Some("Review".into()),
        cwd: Some("/w/a b".into()),
    };
    let b = Metadata {
        native_id: "b".into(),
        title: None,
        cwd: None,
    };
    assert_eq!(metadata(tmp.path(), None), Some(vec![a.clone(), b]));
    assert_eq!(metadata(tmp.path(), Some("a")), Some(vec![a]));
    assert_eq!(metadata(tmp.path(), Some("c")), Some(vec![]));
}
