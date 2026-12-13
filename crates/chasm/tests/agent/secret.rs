use super::{Chasm, ids, support::chasm_bin};
use chasm_protocol::{
    ClientKind, ClientMsg, FetchBody, FetchId, FetchReq, Op, PROTOCOL, Row, ServerMsg, SubId,
    Topic, TopicSnapshot,
    secret::{Answer, Reply, Request},
    wire,
};
use std::{fs, os::unix::net::UnixStream, path::Path, time::Duration};

const SENTINEL: &str = "  SYNTHETIC_9f8c712a_å  ";
const REQUEST: &[&str] = &["secret", "request", "TOKEN", "--purpose", "Test login"];

#[test]
fn secret_usage_never_repeats_a_value() {
    let chasm = Chasm::prepare("secret-args", 0);
    for args in [
        &[REQUEST, &[SENTINEL]].concat()[..],
        &["secret", "request", "TOKEN"],
        &["secret", "request", "_", "--purpose", "Example"],
    ] {
        let out = chasm.run(args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains(SENTINEL));
    }
    let out = chasm.run(REQUEST);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(!chasm.socket.exists());
}

#[test]
fn secret_stdout_and_failure_codes() {
    use std::{os::unix::net::UnixListener, process::Stdio};
    let chasm = Chasm::prepare("secret-result", 0);
    fs::create_dir_all(chasm.socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&chasm.socket).unwrap();
    for (reply, code, stdout) in [
        (Reply::Path("/tmp/fixture".into()), 0, "/tmp/fixture\n"),
        (Reply::Timeout, 4, ""),
        (Reply::Cancelled, 5, ""),
    ] {
        let child = chasm
            .command(REQUEST)
            .env("CHASM_SESSION", "01ARZ3NDEKTSV4RRFFQ69G5FAV")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (mut socket, _) = listener.accept().unwrap();
        assert!(matches!(
            wire::read::<ClientMsg>(&mut socket).unwrap(),
            Some(ClientMsg::Hello { .. })
        ));
        let Some(ClientMsg::Fetch {
            req,
            what:
                FetchReq::Secret {
                    request: Request::Start(label),
                    ..
                },
        }) = wire::read(&mut socket).unwrap()
        else {
            panic!("expected request")
        };
        assert_eq!(label.name, "TOKEN");
        wire::write(&mut socket, &ServerMsg::DaemonReady {}).unwrap();
        wire::write(
            &mut socket,
            &ServerMsg::FetchResult {
                req,
                body: Ok(FetchBody::Secret(reply)),
            },
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(code));
        assert_eq!(output.stdout, stdout.as_bytes());
        assert_eq!(output.stderr.is_empty(), code == 0);
    }
}

fn pending(chasm: &Chasm) -> (UnixStream, chasm_model::SessionId, String) {
    let session = ids(chasm)[0].parse().unwrap();
    let mut socket = UnixStream::connect(&chasm.socket).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    wire::write(
        &mut socket,
        &ClientMsg::Hello {
            protocol_min: PROTOCOL,
            protocol_max: PROTOCOL,
            channel: chasm.channel.clone(),
            client: ClientKind::Ctl,
            build_id: "test".into(),
            build_seq: 0,
        },
    )
    .unwrap();
    wire::write(
        &mut socket,
        &ClientMsg::Subscribe {
            sub: SubId(1),
            topic: Topic::Live { session },
        },
    )
    .unwrap();
    loop {
        let secret = match wire::read::<ServerMsg>(&mut socket).unwrap().unwrap() {
            ServerMsg::Snapshot {
                body: TopicSnapshot::Live { live },
                ..
            } => live.secret,
            ServerMsg::Delta { ops, .. } => ops.into_iter().find_map(|op| match op {
                Op::Upsert(row) => match *row {
                    Row::Live(live) => live.secret,
                    _ => None,
                },
                _ => None,
            }),
            _ => None,
        };
        if let Some(p) = secret {
            return (socket, session, p.id);
        }
    }
}

fn respond(chasm: &Chasm, provide: bool) {
    let (mut socket, session, id) = pending(chasm);
    let request = if provide {
        Request::Provide {
            id,
            answer: Answer::try_from(SENTINEL.to_owned()).unwrap(),
        }
    } else {
        Request::Decline { id }
    };
    let msg = ClientMsg::Fetch {
        req: FetchId(2),
        what: FetchReq::Secret { session, request },
    };
    assert!(!format!("{msg:?}").contains(SENTINEL));
    wire::write(&mut socket, &msg).unwrap();
    loop {
        let msg = wire::read::<ServerMsg>(&mut socket).unwrap().unwrap();
        assert!(!format!("{msg:?}").contains(SENTINEL));
        if let ServerMsg::FetchResult { body, .. } = msg {
            assert_eq!(body, Ok(FetchBody::Secret(Reply::Settled)));
            return;
        }
    }
}

fn check_tree(path: &Path) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            check_tree(&entry.path());
        } else if kind.is_file() {
            let bytes = fs::read(entry.path()).unwrap();
            assert!(
                !bytes
                    .windows(SENTINEL.trim().len())
                    .any(|w| w == SENTINEL.trim().as_bytes()),
                "fixture escaped to {:?}",
                entry.path()
            );
        }
    }
}

fn consumer(chasm: &Chasm, command: &str) {
    let prompt = format!(
        "run path=$('{}' secret request TOKEN --purpose 'Test login') || exit 1; {command}",
        chasm_bin().display()
    );
    chasm.ok(&["agent", "new", &prompt]);
    respond(chasm, true);
    chasm.ok(&["agent", "wait", "proj", "--timeout", "30s"]);
}

#[test]
fn secret_silent_retry_stays_out_of_history() {
    let chasm = Chasm::start("secret-retry", 1);
    let expected = chasm.fake.path().join("expected");
    fs::write(&expected, SENTINEL).unwrap();
    consumer(
        &chasm,
        &format!(
            r#"for attempt in 1 2; do cmp -s '{}' "$path" || exit 1; done; printf '%s\n' "$path" > delivered"#,
            expected.display()
        ),
    );
    let path = fs::read_to_string(chasm.repo.join("delivered")).unwrap();
    assert!(path.starts_with('/') && path.lines().count() == 1);
    assert!(!Path::new(path.trim_end()).exists());
    let read = chasm.ok(&["ctl", "timeline", &ids(&chasm)[0]]);
    assert!(!read.contains(SENTINEL.trim()));
    assert!(chasm.ok(&["history", "search", "9f8c712a"]).is_empty());
    assert!(
        !chasm
            .ok(&["ctl", "tail", &ids(&chasm)[0]])
            .contains(SENTINEL.trim())
    );
    let out = chasm
        .command(REQUEST)
        .env("CHASM_SESSION", &ids(&chasm)[0])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    chasm.ok(&["ctl", "stop"]);
    check_tree(chasm.home.path());
}

#[test]
fn secret_echo_is_ordinary_tool_output() {
    let chasm = Chasm::start("secret-echo", 1);
    consumer(&chasm, r#"cat "$path""#);
    assert!(
        chasm.ok(&["ctl", "timeline", &ids(&chasm)[0]])
            .contains(SENTINEL.trim())
    );
}

#[test]
fn secret_decline_and_duplicate_have_distinct_exits() {
    use std::process::Stdio;
    let chasm = Chasm::start("secret-decline", 1);
    chasm.ok(&["agent", "new", "approval please"]);
    let mut cmd = chasm.command(REQUEST);
    cmd.env("CHASM_SESSION", &ids(&chasm)[0])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn().unwrap();
    drop(pending(&chasm));
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(6));
    assert!(out.stdout.is_empty());
    respond(&chasm, false);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    assert!(
        chasm.ok(&["agent", "read", "proj"])
            .contains("approval: Bash")
    );
}
