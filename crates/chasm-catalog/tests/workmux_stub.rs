//! workmux invocation, output capture and process lifetime against a stub.

mod support;

use std::time::{Duration, Instant};

use chasm_catalog::{Catalog, CreateRequest, FailureKind, create_worktree};
use support::Sandbox;

const RECEIPT: &str = r#"{"schema_version":1,"handle":"feat","branch":"feat","worktree_path":"/w/feat","working_directory":"/w/feat/app","base_branch":"main","post_create_hooks_run":2,"future":true}"#;

fn request(timeout: Duration) -> CreateRequest<'static> {
    CreateRequest {
        branch: "feat",
        base: Some("main"),
        name: None,
        timeout,
    }
}

fn setup(stub: &str) -> (Sandbox, Catalog) {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    sandbox.script("workmux", stub);
    let catalog = Catalog::load(&sandbox.tools, &repo).unwrap();
    (sandbox, catalog)
}

#[test]
fn success_returns_receipt_and_log_with_args_cwd_env_and_closed_stdin() {
    let (sandbox, catalog) = setup(&format!(
        r#"out="$CHASM_TEST_OUT"
printf '%s\n' "$@" > "$out/args"
pwd -P > "$out/cwd"
printf '%s' "${{GIT_DIR-unset}}" > "$out/git_dir"
cat > "$out/stdin"
echo "hook says hi" >&2
echo '{RECEIPT}'
"#
    ));
    let out = sandbox.path("out");
    std::fs::create_dir(&out).unwrap();
    let mut tools = sandbox.tools.clone();
    tools.env.push(("CHASM_TEST_OUT".into(), out.clone().into()));
    tools.env.push(("GIT_DIR".into(), "/elsewhere".into()));

    let created =
        create_worktree(&tools, &catalog.project, &request(Duration::from_secs(30))).unwrap();
    assert_eq!(created.handle, "feat");
    assert_eq!(created.worktree_path, std::path::Path::new("/w/feat"));
    assert_eq!(
        created.working_directory,
        std::path::Path::new("/w/feat/app")
    );
    assert_eq!(created.base_branch.as_deref(), Some("main"));
    assert_eq!(created.post_create_hooks_run, 2);
    assert_eq!(created.log.text, "hook says hi\n");

    let read = |name: &str| std::fs::read_to_string(out.join(name)).unwrap();
    assert_eq!(
        read("args"),
        "add\n--headless\n--json\n--base\nmain\n--\nfeat\n"
    );
    assert_eq!(
        read("cwd").trim_end(),
        catalog.project.root.to_str().unwrap()
    );
    assert_eq!(read("git_dir"), "unset");
    assert_eq!(read("stdin"), "");
}

#[test]
fn failing_hook_returns_exit_status_and_hook_output() {
    let (sandbox, catalog) = setup(
        "echo 'installing deps'\n\
         echo 'npm ERR! missing script' >&2\n\
         echo 'Error: Lifecycle hook command failed with exit code 3' >&2\n\
         exit 1\n",
    );
    // The stub's stdout line is not a hook log line: workmux redirects hook
    // stdout to stderr, so only stderr is the log.
    let failure = create_worktree(
        &sandbox.tools,
        &catalog.project,
        &request(Duration::from_secs(30)),
    )
    .unwrap_err();
    let FailureKind::Exited(status) = failure.kind else {
        panic!("{failure:?}");
    };
    assert_eq!(status.code(), Some(1));
    assert!(failure.log.text.contains("npm ERR! missing script"));
    assert!(failure.log.text.ends_with("exit code 3\n"));
}

#[test]
fn background_process_holding_stderr_does_not_delay_success() {
    let (sandbox, catalog) = setup(&format!(
        "sleep 20 >&2 &\necho $! > \"$0.bg\"\necho '{RECEIPT}'\n"
    ));
    let start = Instant::now();
    let created = create_worktree(
        &sandbox.tools,
        &catalog.project,
        &request(Duration::from_secs(30)),
    )
    .unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(created.handle, "feat");
    // A successful run leaves hook processes alone.
    let bg = read_pid(&sandbox, "bg");
    assert!(alive(bg));
    let _ = std::process::Command::new("kill")
        .arg(bg.to_string())
        .status();
}

#[test]
fn timeout_kills_the_process_group_and_keeps_output() {
    let (sandbox, catalog) = setup(
        "sh -c 'echo $$ > \"$0.tmp\"; mv \"$0.tmp\" \"$0.child\"; sleep 30' \"$0\" &\n\
         while [ ! -e \"$0.child\" ]; do sleep 0.01; done\n\
         echo 'provisioning...' >&2\n\
         sleep 30\n",
    );
    let start = Instant::now();
    let failure = create_worktree(
        &sandbox.tools,
        &catalog.project,
        &request(Duration::from_secs(2)),
    )
    .unwrap_err();
    assert!(matches!(failure.kind, FailureKind::TimedOut), "{failure:?}");
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(
        failure.log.text.contains("provisioning..."),
        "{:?}",
        failure.log
    );

    let child = read_pid(&sandbox, "child");
    // The hook descendant was in the group and is gone once reaped by init.
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(child) {
        assert!(Instant::now() < deadline, "descendant {child} survived");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A pid the stub wrote next to itself.
fn read_pid(sandbox: &Sandbox, extension: &str) -> i32 {
    let path = sandbox.path("bin/workmux").with_extension(extension);
    std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn alive(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn rejects_unreadable_receipts() {
    for (stub, needle) in [
        ("echo 'not json'\n", "expected"),
        (
            r#"echo '{"schema_version":2}'"#,
            "unsupported schema_version 2",
        ),
        (r#"echo '{"schema_version":1}'"#, "missing field"),
        ("true\n", "stdout is empty"),
    ] {
        let (sandbox, catalog) = setup(stub);
        let failure = create_worktree(
            &sandbox.tools,
            &catalog.project,
            &request(Duration::from_secs(30)),
        )
        .unwrap_err();
        let FailureKind::BadReceipt { error, .. } = &failure.kind else {
            panic!("{stub}: {failure:?}");
        };
        assert!(error.contains(needle), "{stub}: {error}");
    }
}

#[test]
fn keeps_the_tail_of_a_large_log() {
    let (sandbox, catalog) = setup(
        "i=0; while [ $i -lt 6000 ]; do echo \"line $i of noisy hook output padded to be long enough\" >&2; i=$((i+1)); done\n\
         echo 'Error: the end' >&2\nexit 1\n",
    );
    let failure = create_worktree(
        &sandbox.tools,
        &catalog.project,
        &request(Duration::from_secs(30)),
    )
    .unwrap_err();
    assert!(failure.log.truncated);
    assert!(failure.log.text.len() <= 256 * 1024);
    assert!(failure.log.text.ends_with("Error: the end\n"));
}

#[test]
fn missing_workmux_is_a_spawn_failure() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo();
    let catalog = Catalog::load(&sandbox.tools, &repo).unwrap();
    let failure = create_worktree(
        &sandbox.tools,
        &catalog.project,
        &request(Duration::from_secs(5)),
    )
    .unwrap_err();
    assert!(matches!(failure.kind, FailureKind::Spawn(_)), "{failure:?}");
}
