use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn background_requests_are_answered_only_during_the_scripted_wait() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("script-0"),
        r#"{"dir":"in","msg":{"id":0,"result":{}},"respond":{"mcpServerStatus/list":{"data":[]}}}
{"dir":"in","msg":{"method":"mcpServerStatus/list","id":"after"}}
{"dir":"out","msg":{"id":"after","result":{"done":true}}}"#,
    )
    .unwrap();
    let fake = chasm_fake::locate::own_bin("CHASM_FAKE_CODEX", env!("CARGO_BIN_EXE_fake-codex"));
    let mut child = Command::new(fake)
        .env("FAKE_CODEX_DIR", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.as_mut().unwrap();
    for msg in [
        json!({"method":"mcpServerStatus/list","id":1}),
        json!({"method":"mcpServerStatus/list","id":"two"}),
        json!({"id":0,"result":{"decision":"cancel"}}),
        json!({"method":"mcpServerStatus/list","id":3}),
    ] {
        writeln!(stdin, "{msg}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let replies = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        replies,
        [
            json!({"id":1,"result":{"data":[]}}),
            json!({"id":"two","result":{"data":[]}}),
            json!({"id":3,"result":{"done":true}}),
        ]
    );
}
