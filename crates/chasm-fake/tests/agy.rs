//! That `fake-agy` holds its client to the script, over stdio.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};

use chasm_fake::agy::{self as scenario, Step};

fn spawn(dir: &Path) -> Child {
    let fake = chasm_fake::locate::own_bin("CHASM_FAKE_AGY", env!("CARGO_BIN_EXE_fake-agy"));
    Command::new(fake)
        .args(["acp", "--disable-telemetry"])
        .env("FAKE_AGY_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn finish(mut child: Child, stdin: Option<ChildStdin>) -> (ExitStatus, String) {
    drop(stdin);
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    (status, stderr)
}

#[test]
fn a_client_off_script_fails_the_fake() {
    let dir = tempfile::tempdir().unwrap();
    scenario::install("simple-turn", dir.path()).unwrap();
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"session/new","params":{{}}}}"#
    )
    .unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(
        stderr.contains("expected method \"initialize\""),
        "{stderr}"
    );
}

#[test]
fn an_answer_to_the_agent_must_match_the_recorded_one() {
    let dir = tempfile::tempdir().unwrap();
    scenario::install("approval-always", dir.path()).unwrap();
    let script = std::fs::read_to_string(dir.path().join("script-0")).unwrap();
    // Up to the permission request, then deny where the script allowed.
    let cut = script
        .find(r#""dir": "in", "msg": {"jsonrpc": "2.0", "id": "1""#)
        .unwrap();
    let head = &script[..script[..cut].rfind('\n').unwrap() + 1];
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for step in scenario::parse(head).unwrap() {
        match step {
            Step::Expect { msg, .. } => writeln!(stdin, "{msg}").unwrap(),
            Step::Emit(_) => {
                stdout.read_line(&mut String::new()).unwrap();
            }
            _ => {}
        }
    }
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":"1","result":{{"outcome":{{"outcome":"selected","optionId":"deny"}}}}}}"#
    )
    .unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(stderr.contains("expected another answer"), "{stderr}");
}

#[test]
fn the_fake_holds_the_client_to_the_recorded_session_and_capabilities() {
    use chasm_acp::wire;
    let dir = tempfile::tempdir().unwrap();
    scenario::install("simple-turn", dir.path()).unwrap();
    let script = std::fs::read_to_string(dir.path().join("script-0")).unwrap();
    let steps = scenario::parse(&script).unwrap();
    let Step::Expect { msg: init, .. } = &steps[0] else {
        panic!()
    };
    // Without form elicitation, agy asks its questions as text.
    let mut no_forms = init.clone();
    no_forms["params"]["clientCapabilities"]
        .as_object_mut()
        .unwrap()
        .remove("elicitation");
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{no_forms}").unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(
        stderr.contains("expected elicitation capabilities"),
        "{stderr}"
    );

    let dir = tempfile::tempdir().unwrap();
    scenario::install("simple-turn", dir.path()).unwrap();
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for msg in [
        wire::initialize(1.into(), "chasm", "0.1.0"),
        wire::new_session(2.into(), "/work"),
    ] {
        writeln!(stdin, "{}", msg.to_value()).unwrap();
        stdout.read_line(&mut String::new()).unwrap();
    }
    let prompt = wire::prompt(3.into(), "another-session", "What is 2+2?", None);
    writeln!(stdin, "{}", prompt.to_value()).unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(stderr.contains("expected session"), "{stderr}");
}
