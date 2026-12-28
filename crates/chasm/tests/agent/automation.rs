//! `chasm automation`, with a run whose agent reports from its own shell.

use std::time::{Duration, Instant};

use crate::support::{Chasm, chasm_bin, text};

fn json(chasm: &Chasm, args: &[&str]) -> serde_json::Value {
    serde_json::from_str(&chasm.ok(args)).unwrap()
}

#[test]
fn an_automation_is_added_run_read_changed_and_deleted() {
    let chasm = Chasm::start("automation", 3);
    let report = format!(
        "run '{}' automation report attention 'the page is down'",
        chasm_bin().display()
    );
    let cron = ["--cron", "0 9 * * 1-5", "--mode", "plan"];
    let mut add = vec!["automation", "add", "Page check", &report];
    add.extend(cron);
    let added = chasm.ok(&add);
    for want in [
        "Added Page check",
        "weekdays at 9:00 (0 9 * * 1-5)",
        "this one",
        "the main checkout",
        "claude",
        "plan",
    ] {
        assert!(added.contains(want), "{want}: {added}");
    }
    let repo = chasm.repo.canonicalize().unwrap();
    assert!(added.contains(repo.to_str().unwrap()), "{added}");

    let out = chasm.ok(&["automation", "run", "page check"]);
    assert!(out.starts_with("started a run of Page check"), "{out}");
    let deadline = Instant::now() + Duration::from_secs(60);
    let shown = loop {
        let shown = chasm.ok(&["automation", "show", "Page check"]);
        if shown.contains("attention: the page is down") {
            break shown;
        }
        assert!(Instant::now() < deadline, "{shown}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        shown.contains(&format!("\nPrompt:\n\n  {report}\n")),
        "{shown}"
    );
    assert!(shown.contains("asked for · chasm agent read "), "{shown}");
    let list = json(&chasm, &["automation", "list", "--json"]);
    assert_eq!(list[0]["name"], "Page check");
    assert_eq!(list[0]["schedule"], "weekdays at 9:00 (0 9 * * 1-5)");
    // A run's chat is in no list of agents.
    assert!(!chasm.ok(&["agent", "list"]).contains("Page check"));

    let change = ["automation", "change", "Page check", "--every", "6h"];
    let changed = chasm.ok(&[&change[..], &["--new-worktree"]].concat());
    for want in ["every 6h", "a new worktree"] {
        assert!(changed.contains(want), "{want}: {changed}");
    }
    let paused = json(&chasm, &["automation", "pause", "Page check", "--json"]);
    assert_eq!(paused["paused"], serde_json::json!({"User": {}}));
    let list = chasm.ok(&["automation", "list"]);
    assert!(list.contains("next run: none, it is paused"), "{list}");
    let resumed = chasm.ok(&["automation", "resume", "Page check"]);
    assert!(resumed.contains("next run: "), "{resumed}");
    let session = (shown.split("chasm agent read ").nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap();
    let run = json(&chasm, &["automation", "run", "Page check", "--json"]);
    assert_eq!(run["started"], true);
    chasm.ok(&["automation", "pause", "Page check"]);
    let deleted = chasm.ok(&["automation", "delete", "Page check"]);
    for want in ["Undo shows in the app for 8 seconds", "`pause` is better"] {
        assert!(deleted.contains(want), "{want}: {deleted}");
    }
    let list = chasm.ok(&["automation", "list"]);
    assert!(list.starts_with("no automations"), "{list}");
    let out = chasm.run(&["agent", "restore", session]);
    assert!(!out.status.success());
    assert!(text(&out).contains("was deleted"), "{}", text(&out));
    // Also once nothing of the chat is left.
    let unknown = "01AAAAAAAAAAAAAAAAAAAAAAAA";
    let out = chasm.run(&["agent", "restore", unknown]);
    assert!(text(&out).contains("no agent"), "{}", text(&out));
}

/// Two may have one name: each is then named by its ID, also in what the
/// commands say to run next.
#[test]
fn automations_with_one_name_are_told_apart() {
    let chasm = Chasm::start("automation-twins", 1);
    let prompt = "Say \"it's fine\":\n```sh\nfor f in *.log; do echo \"$f\" `date`; done\n```";
    let file = chasm.repo.join("prompt.md");
    std::fs::write(&file, prompt).unwrap();
    let file = file.to_str().unwrap();
    let add = |cron| chasm.ok(&["automation", "add", "Twin", "--cron", cron, "--file", file]);
    assert!(add("0 9 * * *").contains("`chasm automation show Twin`"));
    let second = add("0 8 * * *");
    let list = json(&chasm, &["automation", "list", "--json"]);
    let ids: Vec<_> = (0..2).map(|i| list[i]["id"].as_str().unwrap()).collect();
    let show = format!("`chasm automation show {}`", ids[1]);
    assert!(second.contains(&show), "{second}");

    let out = chasm.run(&["automation", "pause", "twin"]);
    assert!(!out.status.success());
    let out = text(&out);
    for want in [ids[0], ids[1]] {
        assert!(out.contains(want), "{want}: {out}");
    }
    let shown = json(&chasm, &["automation", "show", ids[1], "--json"]);
    assert_eq!(shown["prompt"], prompt);
    chasm.ok(&["automation", "change", ids[1], "Another prompt"]);
    let shown = json(&chasm, &["automation", "show", ids[1], "--json"]);
    assert_eq!(shown["prompt"], "Another prompt");
}
