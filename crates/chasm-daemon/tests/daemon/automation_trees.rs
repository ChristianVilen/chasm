//! Automations whose runs each get a worktree: what comes of it as a run
//! starts, ends, waits to be merged and is replied to, and as chasmd dies on
//! the way, against a real chasmd, repository, `gh` stub and fake agents.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_daemon::publish::pr::GH_BIN_ENV;
use chasm_model::{SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, AutomationDetail, AutomationHold, AutomationId, AutomationLeft,
    AutomationNoticeKind, AutomationOutcome, AutomationPlace, AutomationRunRow, Created, Rejection,
    RemovalPolicy, ReportKind, WorktreeRef,
};
use support::live::link_script;
use support::wait_until;

use crate::automations::{DAY, MINUTE, Rig, code, reported};
use crate::worktrees::{git, inspect};

/// Answers a lookup by branch with `answer` beside it, once no `hold` is
/// there; `asked` says that it waits for that.
const GH: &str = "#!/bin/sh\ncd \"$(dirname \"$0\")\"\n\
                  while [ -e hold ]; do : > asked; sleep 0.02; done\ncat answer\n";
const NO_PULL: &str = r#"{"data":{"r0":{"b0":{"nodes":[]}}}}"#;

const COMMIT: &str = "echo new > file && git add -A && \
                      git -c user.name=t -c user.email=t@t commit -qm work";

/// The repository `work` in `home`, a clone of `forge`, whose remote still
/// names github.com.
fn repository(home: &Path, config: &str) -> Vec<(&'static str, std::ffi::OsString)> {
    let (root, forge) = (home.join("work"), home.join("forge/acme/widget.git"));
    fs::create_dir_all(&forge).unwrap();
    git(&forge, &["init", "-q", "--bare", "-b", "main"]);
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    if !config.is_empty() {
        fs::write(root.join(".chasm.yaml"), config).unwrap();
    }
    fs::write(root.join("README"), "hello\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let url = "git@github.com:acme/widget.git";
    git(&root, &["remote", "add", "origin", url]);
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    let real = Command::new("which").arg("git").output().unwrap().stdout;
    let real = String::from_utf8(real).unwrap().trim().to_owned();
    link_script(
        &bin.join("git"),
        &format!(
            "#!/bin/sh\nIFS= read -r forge < \"$0.forge\"\n\
             case \" $* \" in *\" fetch \"*|*\" push \"*) exec '{real}' \
             -c \"url.$forge/.insteadOf=git@github.com:\" \"$@\";; esac\nexec '{real}' \"$@\"\n"
        ),
    );
    let forges = home.join("forge");
    fs::write(bin.join("git.forge"), format!("{}\n", forges.display())).unwrap();
    pushed(home, &root, "main");
    link_script(&bin.join("gh"), GH);
    fs::write(bin.join("answer"), NO_PULL).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    vec![
        ("PATH", path.into()),
        (GH_BIN_ENV, bin.join("gh").into_os_string()),
    ]
}

fn pushed(home: &Path, dir: &Path, branch: &str) {
    // Another thread may hold the script open for writing across a fork.
    let out = Command::new("sh")
        .arg(home.join("bin/git"))
        .current_dir(dir)
        .args(["push", "-q", "-u", "origin", branch])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

struct Trees {
    rig: Rig,
    home: PathBuf,
}

impl Trees {
    fn new() -> Self {
        Self::with_config("")
    }

    fn with_config(config: &str) -> Self {
        Self::start(None, config)
    }

    /// [`Trees::with_config`] with a chasmd that dies at `point`.
    fn dying(point: &'static str, config: &str) -> Self {
        Self::start(Some(point), config)
    }

    fn start(dies_at: Option<&'static str>, config: &str) -> Self {
        let mut home = PathBuf::new();
        let rig = Rig::start(dies_at, |at| {
            home = at.to_owned();
            repository(at, config)
        });
        let mut this = Self { rig, home };
        this.looks_away();
        this
    }

    fn looks_away(&mut self) {
        self.rig
            .app
            .client
            .showing(chasm_client::Showing::default());
    }

    fn add(&mut self, prompt: &str) -> AutomationId {
        let mut automation = Box::new(self.rig.new_automation(prompt));
        automation.name = "Fix flaky tests".into();
        automation.place = AutomationPlace::Worktree;
        match self.rig.app.act(Action::AddAutomation { automation }) {
            ActResult::Done {
                created: Some(Created::Automation { automation }),
                ..
            } => automation.id,
            other => panic!("{other:?}"),
        }
    }

    /// Runs `id` for the `n`th time, a day later, until it is over and what
    /// it left is known.
    #[track_caller]
    fn night(&mut self, id: &AutomationId, n: usize) -> AutomationRunRow {
        self.rig.sleep(DAY);
        self.looked(id, n)
    }

    /// [`Trees::night`] for a held run, whose agent reports that all is well.
    #[track_caller]
    fn quiet_night(&mut self, id: &AutomationId, n: usize) -> AutomationRunRow {
        self.rig.sleep(DAY);
        let session = self.rig.going(id, n);
        self.rig.report(session, ReportKind::Quiet, "nothing");
        self.rig.finish();
        let run = self.looked(id, n);
        assert_eq!(run.outcome, reported(ReportKind::Quiet, "nothing"));
        fs::remove_file(self.rig.dir.join("go")).unwrap();
        run
    }

    #[track_caller]
    fn looked(&mut self, id: &AutomationId, n: usize) -> AutomationRunRow {
        let done = |d: &AutomationDetail| {
            d.runs.len() == n
                && (d.runs.first())
                    .is_some_and(|r| r.outcome.is_some() && (!r.waits || r.left.is_some()))
        };
        self.rig.until("end", id, done).runs.remove(0)
    }

    /// [`Trees::looked`] for a first run that is asked for.
    #[track_caller]
    fn looked_after_run_now(&mut self, id: &AutomationId) -> AutomationRunRow {
        self.rig.done(Action::RunAutomation {
            automation: id.clone(),
        });
        self.looked(id, 1)
    }

    #[track_caller]
    fn released(&mut self, id: &AutomationId) -> AutomationRunRow {
        let free = |d: &AutomationDetail| {
            (d.runs.first()).is_some_and(|r| r.outcome.is_some() && !r.waits)
        };
        self.rig.until("release", id, free).runs.remove(0)
    }

    #[track_caller]
    fn gone(&self, path: &Path) {
        wait_until("the worktree to go", || {
            !path.exists() && self.worktrees() == 1 && self.branches() == "main" && self.ops() == 0
        });
    }

    /// The worktree operations that go on or stopped short.
    fn ops(&self) -> i64 {
        self.rig.count("SELECT count(*) FROM worktree_ops")
    }

    fn worktrees(&self) -> usize {
        git(&self.rig.dir, &["worktree", "list"]).lines().count()
    }

    fn branches(&self) -> String {
        let all = ["for-each-ref", "--format=%(refname:short)", "refs/heads"];
        git(&self.rig.dir, &all)
    }

    /// Waits until run `run` of `session`'s agent, or a later one, has ended
    /// a turn.
    #[track_caller]
    fn answered(&self, session: SessionId, run: u64) {
        let live = &self.rig.live;
        wait_until("the reply's turn", || {
            let now = live.live_state(&session.to_string());
            matches!(now.turn, TurnState::Idle {})
                && now
                    .last_turn_end
                    .is_some_and(|e| u64::from(e.turn.run.0) >= run)
        });
    }

    fn kill_at(&mut self, point: &'static str) {
        self.rig.live.vars.push(("CHASM_TEST_KILL_AT", point));
        self.rig.restart(|_| ());
        self.looks_away();
    }

    /// Has chasmd, which died, start again.
    fn back(&mut self) {
        self.rig.live.wait_exit();
        self.revive();
    }

    fn revive(&mut self) {
        let vars = &mut self.rig.live.vars;
        vars.retain(|(k, _)| *k != "CHASM_TEST_KILL_AT");
        self.rig.back(|_| ());
        self.looks_away();
    }

    fn pull(&self, state: &str, head: &str) {
        let json = format!(
            r#"{{"data":{{"r0":{{"b0":{{"nodes":[{{"number":9,"url":"https://github.com/acme/widget/pull/9","state":"{state}","isDraft":false,"reviewDecision":null,"headRefOid":"{head}","baseRefName":"main","headRepository":{{"nameWithOwner":"acme/widget"}},"baseRepository":{{"nameWithOwner":"acme/widget"}},"statusCheckRollup":null}}]}}}}}}}}"#
        );
        fs::write(self.home.join("bin/answer"), json).unwrap();
    }

    fn remove(&mut self, run: &AutomationRunRow, delete_branch: bool) {
        let worktree = WorktreeRef {
            project: self.rig.project.clone(),
            path: run.worktree.clone().unwrap(),
        };
        loop {
            let shown = inspect(&mut self.rig.app, worktree.clone());
            assert!(shown.agents.iter().all(|a| a.keeps_chat));
            let result = self.rig.app.act(Action::RemoveWorktree {
                worktree: worktree.clone(),
                token: shown.token.unwrap(),
                delete_branch,
                policy: RemovalPolicy::Manual {
                    allow_processes: true,
                },
            });
            match result {
                ActResult::Done { .. } => return,
                // An agent at work starts processes all the time.
                ActResult::Rejected {
                    reason: Rejection::WorktreeChanged { changes, .. },
                } if changes.iter().all(|c| c.starts_with("process ")) => {}
                other => panic!("{other:?}"),
            }
        }
    }

    /// Restores the worktree removed first.
    fn restore(&mut self) {
        let all = ["for-each-ref", "--format=%(refname)", "refs/chasm"];
        let refs = git(&self.rig.dir, &all);
        let snapshot = refs.lines().find(|r| r.contains("fix-flaky-tests"));
        self.rig.done(Action::RestoreWorktree {
            project: self.rig.project.clone(),
            snapshot: snapshot.expect("a snapshot").to_owned(),
        });
    }

    fn queued(&self, session: SessionId) -> i64 {
        self.rig.count(&format!(
            "SELECT count(*) FROM prompts WHERE session_id = '{session}' AND status = 'queued'"
        ))
    }

    /// Why the last resume was refused.
    fn refusal(&self) -> String {
        let sql = "SELECT detail FROM resume_attempts WHERE new_run IS NULL \
                   ORDER BY attempt_id DESC LIMIT 1";
        let db = self.rig.live.env.db();
        db.query_row(sql, [], |r| r.get(0)).unwrap_or_default()
    }
}

fn path(run: &AutomationRunRow) -> PathBuf {
    run.worktree.clone().expect("a worktree").into()
}

/// A run without changes leaves neither worktree nor branch. Its chat stays,
/// and a reply brings the worktree back at the same path; that holds up
/// nothing, and goes again once nothing is left in it.
#[test]
fn a_night_without_changes_leaves_no_worktree_and_answers_a_reply() {
    let mut t = Trees::new();
    let id = t.add("run pwd > \"$HOME/first\"");
    let first = t.night(&id, 1);
    let (tree, session) = (path(&first), first.session.unwrap());
    let branch = first.branch.clone().unwrap();
    assert!(branch.starts_with("auto/fix-flaky-tests/"), "{branch}");
    assert_eq!((first.left.clone(), first.waits), (None, false));
    t.gone(&tree);

    let now = |t: &mut Trees| t.rig.detail(&id).unwrap().runs.pop().unwrap();
    let there = now(&mut t);
    assert_eq!((there.gone, there.back), (true, false));
    t.rig.say(session, "run echo hi > note");
    t.answered(session, 2);
    let there = now(&mut t);
    assert_eq!((there.gone, there.back), (false, true));
    assert_eq!(fs::read_to_string(tree.join("note")).unwrap(), "hi\n");
    assert_eq!(git(&tree, &["branch", "--show-current"]), branch);
    // The next run goes on beside it, at a path of its own.
    let second = t.night(&id, 2);
    assert_ne!(second.worktree, first.worktree);
    wait_until("the second to go", || !path(&second).exists());
    assert!(tree.join("note").exists());
    let expected = AutomationRunRow {
        back: true,
        gone: false,
        ..first
    };
    assert_eq!(t.rig.detail(&id).unwrap().runs[1], expected);

    t.rig.say(session, "run rm note");
    t.gone(&tree);
    assert_eq!(t.rig.count("SELECT count(*) FROM dispositions"), 0);
}

/// What a run changed waits, with every due time counted, until its pull
/// request is merged, squashed: then the next night runs again, at once. The
/// run's chat outlives its thirty days until then.
#[test]
fn changes_wait_until_their_pull_request_is_merged() {
    let mut t = Trees::new();
    let held = t.rig.held();
    let work = format!("test -e \"$HOME/once\" || {{ touch \"$HOME/once\"; {COMMIT}; }}");
    let id = t.add(&format!("{held}; {work}"));
    let first = t.quiet_night(&id, 1);
    let (tree, branch) = (path(&first), first.branch.clone().unwrap());
    let left = AutomationLeft::Changes {
        files: 0,
        commits: 1,
    };
    assert_eq!((first.left.as_ref(), first.waits), (Some(&left), true));
    // Told once, though all is well: not again as it holds up the next.
    let told = t.rig.untold(&id, &[AutomationNoticeKind::Changes]);
    t.rig.tell(&id, &told);
    pushed(&t.home, &tree, &branch);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    t.pull("OPEN", &head);
    for n in 1..=3 {
        t.rig.sleep(DAY);
        let counted = |d: &AutomationDetail| d.runs[0].skipped == n;
        let detail = t.rig.until("count", &id, counted);
        assert_eq!((detail.runs.len(), detail.runs[0].overrun_ms), (1, None));
    }
    t.rig.untold(&id, &[]);
    match t.rig.app.act(Action::RunAutomation {
        automation: id.clone(),
    }) {
        ActResult::Done {
            created: Some(Created::AutomationRun { run, held }),
            ..
        } => {
            assert_eq!(run, first.id);
            let held = *held.expect("held");
            assert_eq!(
                held,
                AutomationHold::Changes {
                    worktree: first.worktree.clone().unwrap(),
                    branch: Some(branch),
                    left: left.clone(),
                }
            );
        }
        other => panic!("{other:?}"),
    }

    // A skip counted after the next shows that chasmd looked at old chats.
    for (ms, skipped) in [(40 * DAY, 43), (DAY, 44)] {
        t.rig.sleep(ms);
        let counted = |d: &AutomationDetail| d.runs[0].skipped == skipped;
        t.rig.until("count", &id, counted);
    }
    assert_eq!(t.rig.sessions(), 1);

    t.pull("MERGED", &head);
    let second = t.quiet_night(&id, 2);
    assert!(!second.waits);
    let detail = t.rig.detail(&id).unwrap();
    assert_eq!((detail.runs[1].skipped, detail.runs[1].waits), (44, false));
    // Who merged it knows of it: it is no news any more.
    assert_eq!(detail.runs[1].left, Some(left));
    assert!(detail.runs[1].seen && detail.row.finding.is_none());
    wait_until("the merged one to go", || !tree.exists());
    let old = format!(
        "SELECT count(*) FROM sessions WHERE session_id = '{}'",
        first.session.unwrap()
    );
    let rig = &t.rig;
    wait_until("the chat to go", || rig.count(&old) == 0);
    let line = t.rig.detail(&id).unwrap().runs.remove(1);
    assert_eq!((line.merged, line.gone), (true, true));
}

/// How the user deals with what a run left.
type Way = fn(&mut Trees, &AutomationRunRow);

/// Changes are released however they are dealt with: merged by hand, or
/// their worktree removed by git.
#[test]
fn changes_are_released_however_they_go() {
    let ways: [(&str, Way); 2] = [
        ("merged", |t, run| {
            let branch = run.branch.as_deref().unwrap();
            git(&t.rig.dir, &["merge", "-q", "--ff-only", branch]);
        }),
        ("removed by git", |t, run| {
            let tree = run.worktree.as_deref().unwrap();
            git(&t.rig.dir, &["worktree", "remove", "--force", tree]);
        }),
    ];
    std::thread::scope(|s| {
        for (how, way) in ways {
            s.spawn(move || {
                let mut t = Trees::new();
                let id = t.add(&format!("run {COMMIT}"));
                let first = t.night(&id, 1);
                assert!(first.waits, "{how}");
                way(&mut t, &first);
                // Noticed with no due time.
                t.released(&id);
                let second = t.night(&id, 2);
                assert_ne!(first.worktree, second.worktree, "{how}");
                let before = t.rig.detail(&id).unwrap().runs.remove(1);
                assert_eq!(before.skipped, 0, "{how}");
                assert_eq!(before.merged, how.starts_with("merged"), "{how}");
                assert_eq!(t.rig.count("SELECT count(*) FROM dispositions"), 0, "{how}");
                // The work is there again for a reply.
                let session = first.session.unwrap();
                t.rig.say(session, "run cp file \"$HOME/seen\"");
                t.answered(session, 2);
                let seen = fs::read_to_string(t.home.join("seen"));
                assert_eq!(seen.unwrap(), "new\n", "{how}");
            });
        }
    });
}

/// A chasmd that dies as it starts a run makes the worktree once more, and
/// leaves nothing of the first.
#[test]
fn a_start_survives_a_crash() {
    std::thread::scope(|s| {
        for point in ["automation-tree-planned", "automation-tree-made"] {
            s.spawn(move || {
                let mut t = Trees::dying(point, HOOK);
                let id = t.add("run test -e hooked && echo ran >> \"$HOME/ran\"");
                t.rig.sleep(DAY);
                t.back();
                let first = t.looked(&id, 1);
                t.gone(&path(&first));
                assert_eq!(t.rig.sessions(), 1, "{point}");
                let ran = fs::read_to_string(t.home.join("ran")).unwrap();
                assert_eq!(ran, "ran\n", "{point}");
                wait_until("the operations to end", || t.ops() == 0);
            });
        }
    });
}

const HOOK: &str = "worktree:\n  hooks:\n    post_create:\n    - touch hooked\n    - echo hooked >> \
                    \"$(git rev-parse --git-path info/exclude)\"\n";

/// One it died in twice, or whose hook fails, is a failed run that leaves
/// nothing but what it was to run with.
#[test]
fn a_failed_start_leaves_nothing() {
    let nothing = |t: &mut Trees, id: &AutomationId, why: &str| {
        let run = t.rig.ended(id, 1).runs.remove(0);
        assert_eq!(code(&run.outcome), why);
        assert_eq!((&run.worktree, run.waits), (&None, false));
        assert_eq!((t.worktrees(), t.branches().as_str()), (1, "main"));
        assert_eq!(t.rig.sessions(), 0);
        let used = "SELECT count(*) FROM automation_runs \
                    WHERE json_extract(definition, '$.prompt') = 'done' \
                    AND json_extract(definition, '$.harness') IS NOT NULL";
        assert_eq!(t.rig.count(used), 1);
    };
    let mut t = Trees::dying("automation-tree-made", "");
    let id = t.add("done");
    t.rig.sleep(DAY);
    t.rig.live.wait_exit();
    t.rig.live.spawn();
    t.back();
    nothing(&mut t, &id, "start_interrupted");
    // The next is tried again.
    t.rig.sleep(DAY);
    assert!(t.rig.ended(&id, 2).runs[0].session.is_some());

    let mut t =
        Trees::with_config("worktree:\n  hooks:\n    post_create:\n    - echo no >&2; exit 3\n");
    let id = t.add("done");
    t.rig.sleep(DAY);
    nothing(&mut t, &id, "worktree_failed");
}

/// A chasmd that dies after a run's end still removes the worktree and lets
/// the next run start.
#[test]
fn an_end_survives_a_crash() {
    std::thread::scope(|s| {
        for point in ["automation-ended", "automation-released"] {
            s.spawn(move || {
                let mut t = Trees::dying(point, "");
                let id = t.add("run true");
                t.rig.sleep(DAY);
                t.back();
                let first = t.released(&id);
                t.gone(&path(&first));
                assert_eq!(first.left, None, "{point}");
                assert!(!t.night(&id, 2).waits, "{point}");
                let session = first.session.unwrap();
                t.rig.say(session, "run pwd > \"$HOME/where\"");
                t.answered(session, 2);
                let at = fs::read_to_string(t.home.join("where")).unwrap();
                assert_eq!(Path::new(at.trim()), path(&first), "{point}");
            });
        }
    });
}

/// A chasmd that dies while it brings a worktree back finishes that first,
/// and the reply gets its answer there.
#[test]
fn a_restore_survives_a_crash() {
    let mut t = Trees::new();
    let id = t.add("run echo x > note; echo y >> README");
    let first = t.night(&id, 1);
    let tree = path(&first);
    t.remove(&first, true);
    t.kill_at("automation-tree-returning");
    let session = first.session.unwrap();
    (t.rig).last_words(session, "run cat note README > \"$HOME/seen\"");
    t.revive();
    t.answered(session, 2);
    let seen = fs::read_to_string(t.home.join("seen")).unwrap();
    assert_eq!(seen, "x\nhello\ny\n");
    assert!(tree.join("note").exists());
    assert_eq!(t.queued(session), 0);
    wait_until("the operations to end", || t.ops() == 0);
}

/// The worktree never goes where something else is. The reply isn't sent
/// then, but kept with the reason, and goes once there is room.
#[test]
fn a_reply_waits_where_something_else_is() {
    let mut t = Trees::new();
    let id = t.add("run true");
    let first = t.night(&id, 1);
    let (tree, session) = (path(&first), first.session.unwrap());
    t.gone(&tree);
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("mine"), "mine").unwrap();
    t.rig.say(session, "run pwd > \"$HOME/where\"");
    wait_until("the refusal", || {
        t.refusal().contains("something else is at")
    });
    assert_eq!(t.queued(session), 1);
    assert_eq!(fs::read_to_string(tree.join("mine")).unwrap(), "mine");

    fs::remove_dir_all(&tree).unwrap();
    t.rig.say(session, "done");
    t.answered(session, 2);
    assert!(t.home.join("where").exists());
}

/// A run whose worktree the user removes while its agent works was stopped by
/// them: no failure, and nothing to tell. Restored, what it had done waits.
#[test]
fn a_run_whose_worktree_is_removed_was_stopped() {
    let mut t = Trees::new();
    let held = t.rig.held();
    let id = t.add(&format!(
        "run echo x > note && {}",
        held.trim_start_matches("run ")
    ));
    t.rig.sleep(DAY);
    t.rig.going(&id, 1);
    let run = t.rig.detail(&id).unwrap().runs.remove(0);
    wait_until("its work", || path(&run).join("note").exists());
    let session = run.session.unwrap();
    // The fake lists a foreground command as a task after 3s, or once told
    // to. One listed between the inspection and the removal refuses that.
    fs::write(t.rig.live.fake.path().join("task"), "").unwrap();
    wait_until("its task", || {
        !(t.rig.live.live_state(&session.to_string()).tasks).is_empty()
    });
    t.rig.wake_up(session);
    t.remove(&run, true);
    let run = t.released(&id);
    assert_eq!(run.outcome, Some(AutomationOutcome::Stopped {}));
    assert_eq!(
        (run.left.clone(), run.gone, run.removed),
        (None, true, true)
    );
    let row = t.rig.detail(&id).unwrap().row;
    assert!(row.failing.is_none() && row.notices.is_empty(), "{row:?}");
    // What would have woken it went with it, and no chat was archived.
    let armed = "SELECT count(*) FROM schedules WHERE ended IS NULL";
    assert_eq!(t.rig.count(armed), 0);
    assert_eq!(t.rig.count("SELECT count(*) FROM dispositions"), 0);

    t.restore();
    let run = t.looked(&id, 1);
    let left = AutomationLeft::Changes {
        files: 1,
        commits: 0,
    };
    assert_eq!((run.left, run.waits), (Some(left), true));
}

/// What the user restores holds up the next run as before, also beside what
/// a newer one left, until all of it is dealt with. A finding is told together
/// with the changes its run left, never before those are known.
#[test]
fn restored_changes_wait_again() {
    let mut t = Trees::new();
    let held = t.rig.held();
    let id = t.add(&format!("{held}; {COMMIT}"));
    t.rig.sleep(DAY);
    let session = t.rig.going(&id, 1);
    t.rig.report(session, ReportKind::Attention, "a disk fails");
    t.rig.finish();
    let any = |d: &AutomationDetail| !d.row.notices.is_empty();
    let told = t.rig.until("notice", &id, any).row.notices.remove(0);
    assert_eq!(told.kind, AutomationNoticeKind::Finding);
    assert!(told.run.left.is_some() && told.run.waits);
    let first = t.looked(&id, 1);
    // Removing the changes tells nobody of the finding.
    t.remove(&first, true);
    assert!(!t.released(&id).seen);
    t.rig.untold(&id, &[AutomationNoticeKind::Finding]);
    let second = t.night(&id, 2);
    assert!(second.waits);
    t.restore();
    let both = |d: &AutomationDetail| d.runs.iter().all(|r| r.waits && r.left.is_some());
    let now = t.rig.until("both to wait", &id, both);
    assert_eq!(now.row.waiting.len(), 1);
    assert_eq!(now.row.waiting[0].id, first.id);

    t.rig.sleep(DAY);
    let skipped = |d: &AutomationDetail| d.runs[0].skipped == 1;
    assert_eq!(t.rig.until("a skip", &id, skipped).runs.len(), 2);
    t.remove(&second, true);
    t.released(&id);
    t.rig.sleep(DAY);
    let skipped = |d: &AutomationDetail| d.runs[1].skipped == 1;
    assert_eq!(t.rig.until("another", &id, skipped).runs.len(), 2);
    t.remove(&first, true);
    t.rig
        .until("the last to go", &id, |d| d.runs.iter().all(|r| !r.waits));
}

/// A deleted automation takes its runs' clean worktrees with it, and leaves
/// one with work in it.
#[test]
fn a_purge_leaves_only_work() {
    let mut t = Trees::new();
    let runs = ["run true", "run echo x > note"].map(|prompt| {
        let id = t.add(prompt);
        let first = t.looked_after_run_now(&id);
        t.rig.done(Action::DeleteAutomation { automation: id });
        path(&first)
    });
    t.rig.sleep(MINUTE);
    let rig = &t.rig;
    wait_until("the purge", || {
        rig.count("SELECT count(*) FROM automations") == 0
    });
    assert_eq!(rig.sessions(), 0);
    assert_eq!(runs.map(|tree| tree.exists()), [false, true]);
}
