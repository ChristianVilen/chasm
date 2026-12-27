//! How far a project's main checkout is behind its remote, checked by a
//! real chasmd against a bare repository, and bringing it up to date.

use crate::support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::TopicHandle;
use chasm_model::Harness;
use chasm_protocol::ctl::{Request as Ctl, Response};
use chasm_protocol::{
    ActResult, Action, BusyReason, Created, FetchBody, FetchReq, GitAct, GitDone, GitRefused,
    ProjectId, Rejection, Row, SendMode, Topic, UpdateRefused, UpstreamRow, WorktreeAgentState,
    WorktreeRef,
};
use support::app::App;
use support::live::Live;
use support::wait_until;

use crate::worktrees::index_rows;

/// A second of chasmd's schedule passes in 5 ms: a project is checked every
/// 1.5 s, and one that failed tried again after 300 ms.
const UNIT: (&str, &str) = ("CHASM_TEST_PR_UNIT_MS", "5");

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str) -> String {
    fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

/// Stands in for a remote's end of a fetch: refuses while `refuse` is
/// beside it, asks for a sign-in while `sign-in` is, and logs when each began and ended.
const UPLOAD_PACK: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
[ -e "$dir/refuse" ] && { echo "fatal: no route" >&2; exit 1; }
[ -e "$dir/sign-in" ] && { echo "git@example.com: Permission denied (publickey)." >&2; exit 1; }
echo begin >> "$dir/log"
[ -e "$dir/slow" ] && sleep 0.3
git upload-pack "$@"
status=$?
echo end >> "$dir/log"
exit $status
"#;

struct Fixture {
    app: App,
    index: TopicHandle,
    live: Live,
    dir: PathBuf,
    _tmp: tempfile::TempDir,
}

/// A project whose `main` tracks `origin`'s, and a clone that gives
/// `origin` commits.
struct Project {
    id: ProjectId,
    root: PathBuf,
    other: PathBuf,
}

impl Fixture {
    fn new(scripts: &[&str]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let pack = dir.join("upload-pack");
        fs::write(&pack, UPLOAD_PACK).unwrap();
        fs::set_permissions(&pack, fs::Permissions::from_mode(0o755)).unwrap();
        let live = Live::with_vars(
            scripts,
            &[
                (chasm_daemon::publish::pr::GH_BIN_ENV, "/nonexistent/gh"),
                UNIT,
            ],
        );
        let mut app = App::new(&live);
        let index = app.subscribe(Topic::Index {});
        Self {
            app,
            index,
            live,
            dir,
            _tmp: tmp,
        }
    }

    /// [`Self::unlisted`], listed in the sidebar.
    fn project(&mut self, name: &str, behind: usize) -> Project {
        let project = self.unlisted(name, behind);
        self.list(&project);
        project
    }

    fn list(&mut self, project: &Project) {
        let project = project.id.clone();
        let done = self.app.act(Action::ListSidebarProject { project });
        assert!(matches!(done, ActResult::Done { .. }), "{done:?}");
    }

    /// A project named `name`, behind by `behind` commits its repository
    /// hasn't heard of.
    fn unlisted(&self, name: &str, behind: usize) -> Project {
        let bare = self.dir.join(format!("{name}.git"));
        let url = bare.to_str().unwrap();
        git(&self.dir, &["init", "-q", "--bare", "-b", "main", url]);
        let root = self.dir.join(name);
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        commit(&root, "README", "hello\n");
        git(&root, &["remote", "add", "origin", url]);
        git(&root, &["push", "-q", "-u", "origin", "main"]);
        let pack = self.dir.join("upload-pack");
        let pack = ["config", "remote.origin.uploadpack", pack.to_str().unwrap()];
        git(&root, &pack);
        let other = self.dir.join(format!("{name}-other"));
        git(&self.dir, &["clone", "-q", url, other.to_str().unwrap()]);
        let mut project = Project {
            id: ProjectId(String::new()),
            root,
            other,
        };
        for n in 0..behind {
            project.push(&format!("newer-{n}"), "newer\n");
        }
        project.id = self.add(&project.root);
        project
    }

    fn add(&self, root: &Path) -> ProjectId {
        match self.live.ctl(Ctl::ProjectAdd {
            path: root.to_owned(),
            name: None,
        }) {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn wait(&mut self, what: &str, id: &ProjectId, cond: impl Fn(Option<&UpstreamRow>) -> bool) {
        let index = self.index;
        self.app.wait(what, |app| {
            index_rows(app, index).iter().any(|row| match row {
                Row::Worktree(w) => w.main && w.project == *id && cond(w.upstream.as_ref()),
                _ => false,
            })
        });
    }

    #[track_caller]
    fn behind(&mut self, project: &Project, n: u64) {
        self.wait(&format!("{n} behind"), &project.id, |up| {
            up.is_some_and(|up| up.behind == Some(n) && up.name == "origin/main" && !up.failed)
        });
    }

    fn update(&mut self, project: &Project, busy: bool) -> ActResult {
        self.app.act(Action::Git {
            worktree: project.worktree(),
            act: GitAct::Update {
                branch: "main".into(),
                busy,
            },
        })
    }

    fn touch(&self, name: &str) {
        fs::write(self.dir.join(name), "").unwrap();
    }
}

impl Project {
    fn push(&self, file: &str, text: &str) -> String {
        let tip = commit(&self.other, file, text);
        git(&self.other, &["push", "-q"]);
        tip
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "main"])
    }

    fn worktree(&self) -> WorktreeRef {
        WorktreeRef {
            project: self.id.clone(),
            path: self.root.to_str().unwrap().to_owned(),
        }
    }
}

fn updated(result: ActResult) -> u64 {
    match result {
        ActResult::Done {
            created:
                Some(Created::Git(GitDone::Updated {
                    branch,
                    from,
                    commits,
                })),
            ..
        } => {
            assert_eq!((&*branch, &*from), ("main", "origin/main"));
            commits
        }
        other => panic!("not updated: {other:?}"),
    }
}

fn refused(result: ActResult) -> UpdateRefused {
    match result {
        ActResult::Rejected {
            reason: Rejection::Git(GitRefused::Update(why)),
        } => why,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn the_count_follows_the_remote_and_the_branch() {
    let mut fx = Fixture::new(&[]);
    let project = fx.project("repo", 2);
    let was = project.head();
    fx.behind(&project, 2);
    assert_eq!(project.head(), was, "a check moves nothing");
    project.push("third", "3\n");
    fx.behind(&project, 3);
    // The user's own pull counts at once.
    git(&project.root, &["pull", "-q", "--ff-only"]);
    fx.behind(&project, 0);
}

#[test]
fn a_failed_check_takes_the_count_away_until_one_succeeds() {
    let mut fx = Fixture::new(&[]);
    let project = fx.project("repo", 1);
    fx.behind(&project, 1);
    fx.touch("refuse");
    fx.wait("the failure", &project.id, |up| {
        up.is_some_and(|up| up.failed && up.behind.is_none() && up.checked_ms.is_some())
    });
    // Counting again tells nothing of the remote.
    commit(&project.root, "mine", "mine\n");
    fx.wait("the commit", &project.id, |up| {
        up.is_some_and(|up| up.ahead == 1 && up.behind.is_none())
    });
    fs::remove_file(fx.dir.join("refuse")).unwrap();
    fx.behind(&project, 1);
}

#[test]
fn a_remote_that_wants_a_sign_in_is_no_count_and_a_refusal() {
    let mut fx = Fixture::new(&[]);
    fx.touch("sign-in");
    let project = fx.project("repo", 1);
    fx.wait("the failure", &project.id, |up| {
        up.is_some_and(|up| up.failed && up.behind.is_none() && up.checked_ms.is_none())
    });
    match refused(fx.update(&project, false)) {
        UpdateRefused::SignIn { from, message } => {
            assert_eq!(from, "origin/main");
            assert!(message.contains("Permission denied"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn only_a_branch_that_tracks_a_remotes_has_a_count() {
    let mut fx = Fixture::new(&[]);
    let project = fx.project("repo", 1);
    fx.behind(&project, 1);
    git(&project.root, &["checkout", "-q", "-b", "elsewhere"]);
    fx.wait("no count on another branch", &project.id, |up| up.is_none());
    let update = fx.update(&project, false);
    let what = vec!["HEAD".to_owned()];
    let reason = Rejection::Git(GitRefused::Changed { what });
    assert_eq!(update, ActResult::Rejected { reason });
    git(&project.root, &["checkout", "-q", "main"]);
    fx.behind(&project, 1);
    git(&project.root, &["branch", "--unset-upstream"]);
    fx.wait("no count untracked", &project.id, |up| up.is_none());
    let branch = "main".to_owned();
    let why = refused(fx.update(&project, false));
    assert_eq!(why, UpdateRefused::Untracked { branch });
}

#[test]
fn a_project_is_fetched_once_the_sidebar_lists_it() {
    let mut fx = Fixture::new(&[]);
    let project = fx.unlisted("repo", 1);
    fx.wait("its branch", &project.id, |up| {
        up.is_some_and(|up| up.behind.is_none() && !up.failed)
    });
    let other = fx.project("other", 1);
    fx.behind(&other, 1);
    let log = fs::read_to_string(fx.dir.join("log")).unwrap();
    assert_eq!(log.matches("begin").count(), 1, "{log}");
    fx.list(&project);
    fx.behind(&project, 1);
}

#[test]
fn projects_are_fetched_one_at_a_time() {
    let mut fx = Fixture::new(&[]);
    fx.touch("slow");
    let projects: Vec<Project> = (0..4).map(|n| fx.project(&format!("p{n}"), 1)).collect();
    for project in &projects {
        fx.behind(project, 1);
    }
    let log = fs::read_to_string(fx.dir.join("log")).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines.len() >= 7, "{log}");
    for pair in lines.chunks(2) {
        assert!(["begin", "end"].starts_with(pair), "{log}");
    }
}

#[test]
fn an_update_moves_main_forward_beside_other_changes() {
    let mut fx = Fixture::new(&[]);
    let project = fx.project("repo", 1);
    fx.behind(&project, 1);
    // One the last check didn't see.
    let tip = project.push("again", "again\n");
    fs::write(project.root.join("README"), "mine\n").unwrap();
    fs::write(project.root.join("loose"), "mine\n").unwrap();
    assert_eq!(updated(fx.update(&project, false)), 2);
    assert_eq!(project.head(), tip);
    assert!(project.root.join("again").exists());
    let status = git(&project.root, &["status", "--porcelain"]);
    assert_eq!(status, "M README\n?? loose");
    fx.behind(&project, 0);
    assert_eq!(updated(fx.update(&project, false)), 0);
}

#[test]
fn an_update_is_refused_with_its_reason_and_changes_nothing() {
    let mut fx = Fixture::new(&[]);
    let project = fx.project("repo", 1);
    fx.behind(&project, 1);
    let was = project.head();
    let from = "origin/main".to_owned();

    fs::write(project.root.join("newer-0"), "mine\n").unwrap();
    let why = refused(fx.update(&project, false));
    let files = vec!["newer-0".to_owned()];
    let from_ = from.clone();
    assert_eq!(why, UpdateRefused::Uncommitted { from: from_, files });
    let mine = fs::read_to_string(project.root.join("newer-0")).unwrap();
    assert_eq!((mine.as_str(), project.head()), ("mine\n", was.clone()));
    fs::remove_file(project.root.join("newer-0")).unwrap();

    fx.touch("refuse");
    match refused(fx.update(&project, false)) {
        UpdateRefused::Unreachable { from: of, .. } => assert_eq!(of, from),
        other => panic!("{other:?}"),
    }
    fs::remove_file(fx.dir.join("refuse")).unwrap();

    let mine = commit(&project.root, "mine", "mine\n");
    let why = refused(fx.update(&project, false));
    assert_eq!(
        why,
        UpdateRefused::Diverged {
            branch: "main".into(),
            from,
            ahead: 1,
            behind: 1,
        }
    );
    assert_eq!(project.head(), mine);
}

#[test]
fn an_update_under_an_agent_at_work_waits_to_be_agreed_to() {
    let mut fx = Fixture::new(&[&crate::worktrees::mid_turn()]);
    let project = fx.project("repo", 1);
    fx.behind(&project, 1);
    let was = project.head();
    let session = match fx.app.act(Action::NewSession {
        parent: None,
        harness: Harness::Claude,
        cwd: project.root.to_string_lossy().into_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}"),
    };
    let sent = fx.app.act(Action::Send {
        attachments: Vec::new(),
        session,
        text: "one".into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    let worktree = project.worktree();
    let app = &mut fx.app;
    wait_until("the agent to work", || {
        let worktree = worktree.clone();
        match app.fetch(FetchReq::InspectWorktree { worktree }) {
            Ok(FetchBody::InspectWorktree { inspection }) => (inspection.agents.iter())
                .any(|a| matches!(a.state, WorktreeAgentState::Working {})),
            other => panic!("{other:?}"),
        }
    });
    match fx.update(&project, false) {
        ActResult::Rejected {
            reason:
                Rejection::Busy {
                    reason: BusyReason::Turn {},
                    agent: Some(agent),
                },
        } => assert_eq!(agent.session, session),
        other => panic!("{other:?}"),
    }
    assert_eq!(project.head(), was);
    assert_eq!(updated(fx.update(&project, true)), 1);
    // With nothing to move there is nothing to ask.
    assert_eq!(updated(fx.update(&project, false)), 0);
}
