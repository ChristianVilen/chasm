//! `chasm agent` against a live chasmd whose agents are fake-claude.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use chasm_claude_rpc::scenario;

/// A chasmd on a channel of its own, with a registered project whose
/// agents answer prompts by their first word (`done`, `approval`, …).
/// Dropping it ends chasmd and every shim and agent it started.
struct Chasm {
    /// First, to drop before the home its runs' records are in.
    _end: chasm_run::procs::ChannelGuard,
    channel: String,
    home: tempfile::TempDir,
    fake: tempfile::TempDir,
    vars: Vec<(&'static str, OsString)>,
    repo: PathBuf,
}

impl Chasm {
    fn start(name: &str, agents: usize) -> Self {
        let chasm = Self::prepare(name, agents);
        chasm.up();
        chasm
    }

    /// The channel, before its chasmd starts.
    fn prepare(name: &str, agents: usize) -> Self {
        let home = tempfile::tempdir().unwrap();
        let fake = tempfile::tempdir().unwrap();
        for n in 0..agents {
            std::fs::write(fake.path().join(format!("script-{n}")), "### respond\n").unwrap();
        }
        // Records each run's CHASM_SESSION before playing its script.
        let claude = home.path().join("claude");
        std::fs::write(
            &claude,
            format!(
                "#!/bin/sh\n\
                 echo \"$CHASM_SESSION\" >> '{fake}/sessions'\n\
                 FAKE_CLAUDE_DIR='{fake}' exec '{bin}' \"$@\"\n",
                fake = fake.path().display(),
                bin = scenario::fake_claude().display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = home.path().join("proj");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let channel = format!("test-agent-{name}-{}", std::process::id());
        let uid = std::os::unix::fs::MetadataExt::uid(&home.path().metadata().unwrap());
        let paths = chasm_core::channel::ChannelPaths::new(
            chasm_core::channel::Channel::parse(&channel).unwrap(),
            home.path(),
            uid,
        );
        Self {
            _end: chasm_run::procs::ChannelGuard::new(paths),
            channel,
            home,
            fake,
            vars: vec![
                (
                    "CHASMD_BIN",
                    scenario::cargo_bin("chasm-daemon", "chasmd", "CHASM_TEST_CHASMD_BIN").into(),
                ),
                (
                    "CHASM_SHIM_BIN",
                    scenario::cargo_bin("chasm-shim", "chasm-shim", "CHASM_TEST_SHIM_BIN").into(),
                ),
                ("CHASM_CLAUDE_BIN", claude.into()),
            ],
            repo,
        }
    }

    /// Starts chasmd and registers the project.
    fn up(&self) {
        self.ok(&["ctl", "start"]);
        self.ok(&["ctl", "project", "add", self.repo.to_str().unwrap()]);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(chasm_bin());
        cmd.args(args)
            .current_dir(&self.repo)
            .env("CHASM_CHANNEL", &self.channel)
            .env("HOME", self.home.path())
            .env_remove("CHASM_SESSION")
            .env_remove("CHASM_WORKTREE")
            .env_remove("CLAUDE_CONFIG_DIR")
            .envs(self.vars.iter().map(|(k, v)| (k, v)));
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Runs `args`, which must succeed, and returns its stdout.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    fn sessions(&self) -> String {
        std::fs::read_to_string(self.fake.path().join("sessions")).unwrap_or_default()
    }
}

fn text(out: &Output) -> String {
    format!(
        "exit {:?}\n{}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The address `new` printed.
fn started(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("started "))
        .unwrap_or_else(|| panic!("no address in {stdout:?}"))
        .to_owned()
}

#[test]
fn new_then_send_wait_prints_the_reply_and_exits_done() {
    let chasm = Chasm::start("new", 1);
    let out = chasm.ok(&["agent", "new", "done first"]);
    let agent = started(&out);
    assert_eq!(agent, "proj");
    assert!(out.contains("\nsent\n"), "{out}");

    let out = chasm.run(&[
        "agent",
        "send",
        &agent,
        "--wait",
        "--timeout",
        "60s",
        "done again",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("done again"), "{stdout}");
    assert!(stdout.contains("reply:"), "{stdout}");

    let list = chasm.ok(&["agent", "list"]);
    assert!(list.contains("proj"), "{list}");
    assert!(list.contains("idle"), "{list}");

    // A prompt the agent stops on for the user.
    let out = chasm.run(&[
        "agent",
        "send",
        &agent,
        "--wait",
        "--timeout",
        "60s",
        "approval please",
    ]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[1] approval: Bash"),
        "{}",
        text(&out)
    );
    chasm.ok(&["agent", "approve", &agent]);
    let out = chasm.run(&["agent", "wait", &agent, "--timeout", "60s"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
}

#[test]
fn an_agent_s_prompt_names_its_sender() {
    let chasm = Chasm::start("from", 2);
    assert_eq!(
        started(&chasm.ok(&["agent", "new", "--wait", "--timeout", "60s", "done first"])),
        "proj"
    );
    let receiver =
        started(&chasm.ok(&["agent", "new", "--wait", "--timeout", "60s", "done second"]));
    // Numbered in creation order once the worktree has two.
    assert_eq!(receiver, "proj/2");
    let sender = "proj/1";
    let ids = chasm.sessions();
    let ids: Vec<&str> = ids.lines().collect();
    assert_eq!(ids.len(), 2, "each run knows its session: {ids:?}");
    let sender_id = ids[0];
    assert_eq!(
        chasm.ok(&["agent", "list", "--json"])
            .lines()
            .filter(|l| l.contains(sender_id))
            .count(),
        1
    );

    let out = chasm
        .command(&[
            "agent",
            "send",
            &receiver,
            "--wait",
            "--timeout",
            "60s",
            "done hello",
        ])
        .env("CHASM_SESSION", sender_id)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let read = chasm.ok(&["agent", "read", &receiver]);
    assert!(
        read.contains(&format!("prompt (from agent {sender}):")),
        "{read}"
    );
    assert!(
        read.contains(&format!("chasm agent send {sender}")),
        "{read}"
    );
    let timeline = chasm.ok(&["ctl", "timeline", ids[1]]);
    assert!(
        timeline.contains(&format!("from {sender_id}")),
        "{timeline}"
    );

    // Sending to yourself is refused.
    let out = chasm
        .command(&["agent", "send", sender, "done hi"])
        .env("CHASM_SESSION", sender_id)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
}

/// Each agent's worktree, by address, from `agent list --json`.
fn worktrees(chasm: &Chasm, args: &[&str]) -> Vec<(String, String)> {
    let mut all = vec!["agent", "list", "--json"];
    all.extend(args);
    chasm.ok(&all)
        .lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            (
                v["address"].as_str().unwrap().to_owned(),
                v["worktree"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[test]
fn list_here_and_remove_follow_the_worktree() {
    let chasm = Chasm::start("remove", 2);
    let wait = ["--wait", "--timeout", "60s"];
    let main = started(&chasm.ok(&[&["agent", "new"][..], &wait, &["done main"]].concat()));
    let other = started(
        &chasm.ok(&[
            &["agent", "new", "--branch", "other"][..],
            &wait,
            &["done other"],
        ]
        .concat()),
    );
    assert_eq!((main.as_str(), other.as_str()), ("proj", "other"));
    let all = worktrees(&chasm, &[]);
    assert_eq!(all.len(), 2, "{all:?}");
    let other_path = all.iter().find(|(a, _)| *a == "other").unwrap().1.clone();

    // --here is the worktree holding the current directory, or
    // CHASM_WORKTREE's.
    let here: Vec<String> = worktrees(&chasm, &["--here"])
        .into_iter()
        .map(|(a, _)| a)
        .collect();
    assert_eq!(here, ["proj"]);
    let out = chasm
        .command(&["agent", "list", "--here"])
        .env("CHASM_WORKTREE", &other_path)
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}", text(&out));
    let rows: Vec<&str> = listed.lines().filter(|l| l.starts_with("  ")).collect();
    assert!(
        rows.len() == 1 && rows[0].ends_with(" ago  other"),
        "{listed}"
    );

    // The main worktree isn't removed.
    let out = chasm.run(&["agent", "remove", "proj", "--yes"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("main worktree"), "{}", text(&out));

    // Work only there stops it until --yes.
    std::fs::write(Path::new(&other_path).join("notes.txt"), "only here").unwrap();
    let out = chasm.run(&["agent", "remove", "other"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.contains("only here: 1 untracked"), "{shown}");
    assert!(shown.contains("? notes.txt"), "{shown}");
    assert!(shown.contains("branch other is kept"), "{shown}");
    assert!(shown.contains("settles: other"), "{shown}");
    assert!(shown.contains("not removed: --yes"), "{shown}");
    assert!(Path::new(&other_path).exists());

    let removed = chasm.ok(&["agent", "remove", "other", "--yes"]);
    assert!(
        removed.contains("removed other; restore it with: chasm worktree restore "),
        "{removed}"
    );
    assert!(!Path::new(&other_path).exists());
    // The branch is kept, as the app keeps it by default, and the agent
    // is settled.
    let branches = Command::new("git")
        .current_dir(&chasm.repo)
        .args(["branch", "--list", "other"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&branches.stdout).contains("other"));
    let live: Vec<String> = worktrees(&chasm, &[]).into_iter().map(|(a, _)| a).collect();
    assert_eq!(live, ["proj"]);
    assert_eq!(worktrees(&chasm, &["--settled"]).len(), 2);
}

/// A worktree's first prompt waits through a failed setup hook, and goes,
/// once, with its sender, when the setup is retried.
#[test]
fn a_new_worktree_s_prompt_waits_out_a_failed_setup() {
    let chasm = Chasm::prepare("held", 2);
    std::fs::write(
        chasm.repo.join(".workmux.yaml"),
        "post_create:\n  - test -e \"$WM_PROJECT_ROOT/../ok\" || { echo installing; exit 3; }\n",
    )
    .unwrap();
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "hooks",
        ],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&chasm.repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    chasm.up();
    let wait = ["--wait", "--timeout", "60s"];
    let sender = started(&chasm.ok(&[&["agent", "new"][..], &wait, &["done main"]].concat()));
    let sender_id = chasm.sessions().trim().to_owned();

    let out = chasm
        .command(
            &[
                &["agent", "new", "--branch", "held"][..],
                &wait,
                &["done first"],
            ]
            .concat(),
        )
        .env("CHASM_SESSION", &sender_id)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.contains("installing"), "{shown}");
    let retry = shown
        .lines()
        .find_map(|l| {
            l.split('`')
                .nth(1)
                .filter(|c| c.starts_with("chasm ctl act retry"))
        })
        .unwrap_or_else(|| panic!("no retry in {shown}"))
        .to_owned();
    assert_eq!(chasm.sessions().lines().count(), 1, "no run starts");

    std::fs::write(chasm.repo.parent().unwrap().join("ok"), "").unwrap();
    let args: Vec<&str> = retry.split(' ').skip(1).collect();
    chasm.ok(&args);
    let out = chasm.run(&["agent", "wait", "held", "--timeout", "60s"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let read = chasm.ok(&["agent", "read", "held"]);
    assert!(
        read.contains(&format!("prompt (from agent {sender}):")),
        "{read}"
    );
    // Sent once, and titled by the message rather than its header.
    assert_eq!(read.matches("\n  done first").count(), 1, "{read}");
    assert!(read.contains("title: done first\n"), "{read}");
    assert_eq!(chasm.sessions().lines().count(), 2);
}

#[test]
fn a_claude_session_from_history_resumes_as_an_agent() {
    let chasm = Chasm::prepare("resume", 1);
    let id = "3f2a9c1e-0000-4000-8000-000000000001";
    let cwd = chasm.repo.display().to_string();
    let line = |kind: &str, ts: &str, text: &str| {
        let content = match kind {
            "assistant" => serde_json::json!([{ "type": "text", "text": text }]),
            _ => serde_json::json!(text),
        };
        serde_json::json!({
            "type": kind,
            "sessionId": id,
            "cwd": cwd,
            "timestamp": ts,
            "message": { "id": text, "content": content },
        })
        .to_string()
            + "\n"
    };
    let dir = chasm.home.path().join(".claude/projects/-proj");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{id}.jsonl")),
        line("user", "2026-01-01T00:00:00Z", "refactor the zebra parser")
            + &line(
                "assistant",
                "2026-01-01T00:00:01Z",
                "The zebra parser is tidy now",
            ),
    )
    .unwrap();
    chasm.up();

    let reference = format!("claude:{id}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let found = chasm.ok(&["history", "search", "zebra"]);
        if found.contains(&reference) {
            assert!(found.contains("refactor the zebra parser"), "{found}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "never indexed: {found:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let shown = chasm.ok(&["history", "show", &reference]);
    assert!(shown.contains("--- turn 1"), "{shown}");
    assert!(shown.contains("The zebra parser is tidy now"), "{shown}");

    let resumed = chasm.ok(&["agent", "resume", &reference]);
    assert!(resumed.contains("resumed as proj"), "{resumed}");
    let out = chasm.run(&[
        "agent",
        "send",
        "proj",
        "--wait",
        "--timeout",
        "60s",
        "done more",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
}

/// `chasm worktree clean` lists the included candidates with their size
/// and holds, and with --yes removes the ones nothing holds.
#[test]
fn clean_lists_then_removes_what_nothing_holds() {
    let chasm = Chasm::start("clean", 0);
    let old = "2020-01-01T00:00:00Z";
    let git = |dir: &Path, args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .env("GIT_COMMITTER_DATE", old)
                .env("GIT_AUTHOR_DATE", old)
                .status()
                .unwrap()
                .success()
        )
    };
    // Everything here was last touched years ago: both are idle. `kept`
    // has a commit only it has.
    git(
        &chasm.repo,
        &["commit", "-q", "--amend", "--allow-empty", "-m", "init"],
    );
    let (spare, kept) = (
        chasm.home.path().join("spare"),
        chasm.home.path().join("kept"),
    );
    for (name, path) in [("spare", &spare), ("kept", &kept)] {
        git(
            &chasm.repo,
            &["worktree", "add", "-q", "-b", name, path.to_str().unwrap()],
        );
    }
    git(&kept, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    for name in ["spare", "kept"] {
        let git_dir = chasm.repo.join(".git/worktrees").join(name);
        let aged = [
            git_dir.join("index"),
            git_dir.join("HEAD"),
            git_dir.join("logs/HEAD"),
            chasm.home.path().join(name),
        ];
        assert!(
            Command::new("touch")
                .args(["-t", "202001010000"])
                .args(&aged)
                .status()
                .unwrap()
                .success()
        );
    }
    chasm.ok(&["ctl", "project", "refresh"]);

    // Merged is the default reason: idle isn't included.
    assert_eq!(chasm.ok(&["worktree", "clean"]), "");
    let listed = chasm.ok(&["worktree", "clean", "--include", "idle"]);
    assert!(listed.contains("idle\tspare\t"), "{listed}");
    assert!(
        listed.contains("idle\tkept\t") && listed.contains("  held: 1 unpushed commit"),
        "{listed}"
    );

    let json = chasm.ok(&["worktree", "clean", "--include", "idle", "--json", "--yes"]);
    let rows: Vec<serde_json::Value> = json
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let row = |b: &str| rows.iter().find(|r| r["branch"] == b).unwrap();
    assert_eq!(row("spare")["removed"]["Ok"], "removed", "{json}");
    assert!(row("kept")["removed"].is_null(), "{json}");
    assert!(!spare.exists());
    assert!(kept.exists());
    // Not merged, its branch stays.
    git(
        &chasm.repo,
        &["rev-parse", "--verify", "-q", "refs/heads/spare"],
    );
    let removed = chasm.ok(&["worktree", "removed"]);
    assert!(removed.contains("spare"), "{removed}");
}

/// The `chasm` under test; see [`chasm_claude_rpc::scenario::own_bin`].
fn chasm_bin() -> std::path::PathBuf {
    chasm_claude_rpc::scenario::own_bin("CHASM_TEST_CHASM_BIN", env!("CARGO_BIN_EXE_chasm"))
}

#[test]
fn new_takes_a_model_and_effort_and_refuses_unknown_ones() {
    let chasm = Chasm::start("choices", 3);
    for (args, wants) in [
        (&["--model", "gpt"][..], "unknown model \"gpt\""),
        (&["--effort", "huge"][..], "unknown effort \"huge\""),
        (
            &["--harness", "pi", "--effort", "low"][..],
            "only once it runs",
        ),
    ] {
        let out = chasm.run(&[&["agent", "new"][..], args, &["done x"]].concat());
        assert!(!out.status.success(), "{}", text(&out));
        assert!(text(&out).contains(wants), "{}", text(&out));
    }
    // Nothing was created for them.
    assert_eq!(chasm.sessions(), "");

    let info = |nth: usize| -> serde_json::Value {
        let id = chasm.sessions().lines().nth(nth).unwrap().to_owned();
        serde_json::from_str(&chasm.ok(&["ctl", "session", "info", &id, "--json"])).unwrap()
    };
    chasm.ok(&[
        "agent",
        "new",
        "--model",
        "opus",
        "--effort",
        "low",
        "--wait",
        "--timeout",
        "60s",
        "done x",
    ]);
    let first = info(0);
    assert_eq!(first["model"], "claude-opus-5-5", "{first}");
    assert_eq!(first["effort"], "low", "{first}");

    // A new worktree's first turn takes them too, and its branch starts
    // from --base.
    let other = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&chasm.repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    other(&["branch", "other"]);
    other(&["worktree", "add", "-q", "--detach", "../elsewhere", "other"]);
    std::fs::write(chasm.repo.join("../elsewhere/marker"), "").unwrap();
    other(&["-C", "../elsewhere", "add", "marker"]);
    other(&["-C", "../elsewhere", "commit", "-q", "-m", "marker"]);
    other(&["-C", "../elsewhere", "branch", "-f", "other", "HEAD"]);
    chasm.ok(&[
        "agent",
        "new",
        "--branch",
        "w",
        "--base",
        "other",
        "--model",
        "opus",
        "--effort",
        "low",
        "--wait",
        "--timeout",
        "60s",
        "done y",
    ]);
    let second = info(1);
    assert_eq!(second["model"], "claude-opus-5-5", "{second}");
    assert_eq!(second["effort"], "low", "{second}");
    let branch = second["worktree"].as_str().unwrap();
    assert!(Path::new(branch).join("marker").exists(), "{second}");

    let out = chasm.run(&["agent", "new", "--branch", "v", "--model", "gpt", "done z"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("unknown model"), "{}", text(&out));
    assert!(worktrees(&chasm, &[]).iter().all(|(a, _)| a != "v"));
}

#[test]
fn new_and_send_fail_at_once_with_the_reason_when_the_agent_cannot_launch() {
    let chasm = Chasm::start("nolaunch", 1);
    let claude = chasm.home.path().join("claude");
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o644)).unwrap();
    let began = std::time::Instant::now();
    let out = chasm.run(&["agent", "new", "done first"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("not an executable"), "{}", text(&out));
    assert!(began.elapsed().as_secs() < 30, "{}", text(&out));

    // Sent to the failed agent, a prompt fails at once too, rather than
    // waiting out the start.
    let out = chasm.run(&["agent", "send", "proj", "done again"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("did not start its turn"),
        "{}",
        text(&out)
    );
    assert!(began.elapsed().as_secs() < 30, "{}", text(&out));
}
