//! The git tool's writes through chasmd: what each does, refuses and
//! leaves when chasmd dies halfway.

use crate::support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_model::{ActionId, Harness};
use chasm_protocol::{
    ActResult, Action, BusyReason, Created, Discard, FetchBody, FetchReq, GitAct, GitDone,
    GitRefused, GitState, Hold, ProjectId, PushRefused, Rejection, Returned, SeenFile, SeenRebase,
    SeenRemote, SendMode, WorktreeAgentState, WorktreeRef,
};

use support::app::App;
use support::live::Live;
use support::wait_until;

const LINES: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

/// A repository on `main` with a worktree on `topic`, one commit behind and
/// one ahead.
struct Fixture {
    live: Live,
    dir: PathBuf,
    root: PathBuf,
    top: PathBuf,
    project: ProjectId,
    _tmp: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn write(dir: &Path, path: &str, text: impl AsRef<[u8]>) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(dir: &Path, path: &str) -> Option<String> {
    fs::read_to_string(dir.join(path)).ok()
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

impl Fixture {
    fn new() -> Self {
        Self::with(&[])
    }

    fn with(scripts: &[&str]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = fs::canonicalize(tmp.path()).unwrap();
        let root = dir.join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        // chasmd's own git commits as it rebases.
        git(&root, &["config", "user.name", "t"]);
        git(&root, &["config", "user.email", "t@t"]);
        write(&root, "a.txt", LINES);
        write(&root, "b.txt", "b\n");
        write(&root, "c.txt", "c\n");
        commit(&root, "init");
        let top = dir.join("topic");
        let to = top.to_str().unwrap();
        git(&root, &["worktree", "add", "-q", "-b", "topic", to]);
        write(&top, "topic.txt", "t\n");
        commit(&top, "topic");
        write(&root, "a.txt", LINES.replace('1', "one"));
        commit(&root, "main moves");
        let live = Live::with_config(scripts, &[], "terminal: { shell: /bin/sh }\n");
        let project = match live.ctl(Ctl::ProjectAdd {
            path: root.clone(),
            name: None,
        }) {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        };
        Self {
            live,
            dir,
            root,
            top,
            project,
            _tmp: tmp,
        }
    }

    fn worktree(&self) -> WorktreeRef {
        WorktreeRef {
            project: self.project.clone(),
            path: self.top.to_string_lossy().into_owned(),
        }
    }

    fn app(&self) -> App {
        let mut app = App::new(&self.live);
        wait_until("chasmd's welcome", || {
            let worktree = self.worktree();
            app.fetch(FetchReq::GitState { worktree }).is_ok()
        });
        app
    }

    fn act(&self, act: GitAct) -> Action {
        Action::Git {
            worktree: self.worktree(),
            act,
        }
    }

    fn state(&self, app: &mut App) -> GitState {
        let worktree = self.worktree();
        match app.fetch(FetchReq::GitState { worktree }) {
            Ok(FetchBody::GitState { state, .. }) => *state,
            other => panic!("{other:?}"),
        }
    }

    fn discard_all(&self, app: &mut App) -> Action {
        let state = self.state(app);
        self.act(GitAct::Discard {
            head: state.head,
            branch: state.branch,
            what: Discard::All {
                version: state.version,
            },
        })
    }

    fn discard_files(&self, app: &mut App, paths: &[&str]) -> Action {
        let state = self.state(app);
        self.act(GitAct::Discard {
            head: state.head,
            branch: state.branch,
            what: Discard::Files {
                files: (state.files.into_iter())
                    .filter(|f| paths.contains(&f.path.as_str()))
                    .collect(),
            },
        })
    }

    fn rebase(&self, app: &mut App) -> Action {
        Action::RebaseWorktree {
            worktree: self.worktree(),
            onto: Some("main".into()),
            from: None,
            set_aside: Some(SeenRebase {
                version: self.state(app).version,
                onto: self.main(),
            }),
        }
    }

    fn main(&self) -> String {
        rev(&self.root, "main")
    }

    fn status(&self) -> String {
        git(&self.top, &["status", "--porcelain", "-uall"])
    }

    /// Starts chasmd again to die at `point`.
    fn dying_at(&mut self, point: &'static str) {
        self.live.kill9();
        self.live.vars.push(("CHASM_TEST_KILL_AT", point));
        self.live.start();
    }

    /// Sends `action` to a chasmd that dies on it, does `meanwhile` and
    /// starts the next. The client of the first is dropped.
    fn crash(&mut self, app: App, action: &Action, meanwhile: impl FnOnce(&Self)) -> ActionId {
        let id = chasm_client::new_action_id();
        app.client.act_with_id(id, action.clone());
        self.live.wait_exit();
        drop(app);
        meanwhile(self);
        self.live.vars.retain(|(k, _)| *k != "CHASM_TEST_KILL_AT");
        self.live.start();
        id
    }

    fn running(&self) -> u32 {
        let sql = "SELECT COUNT(*) FROM git_ops WHERE running IS NOT NULL";
        (self.live.env.db())
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }
}

fn rev(dir: &Path, rev: &str) -> String {
    git(dir, &["rev-parse", rev]).trim().to_owned()
}

fn done(result: ActResult) -> GitDone {
    match result {
        ActResult::Done {
            created: Some(Created::Git(done)),
            ..
        } => done,
        other => panic!("not done: {other:?}"),
    }
}

fn refused(result: ActResult) -> GitRefused {
    match result {
        ActResult::Rejected {
            reason: Rejection::Git(refused),
        } => refused,
        other => panic!("not refused: {other:?}"),
    }
}

fn failure(result: ActResult) -> String {
    match result {
        ActResult::Rejected {
            reason: Rejection::WorktreeFailed(failure),
        } => failure.message,
        other => panic!("not failed: {other:?}"),
    }
}

fn set_aside(result: ActResult) -> Option<Returned> {
    match result {
        ActResult::Done {
            created: Some(Created::Rebased { set_aside, .. }),
            ..
        } => set_aside.map(|s| *s),
        other => panic!("not rebased: {other:?}"),
    }
}

/// Uncommitted changes of several kinds that no commit here conflicts with.
fn change(top: &Path) {
    write(top, "a.txt", LINES.replace('9', "nine"));
    write(top, "b.txt", "staged\n");
    git(top, &["add", "b.txt"]);
    write(top, "b.txt", "and more\n");
    fs::remove_file(top.join("c.txt")).unwrap();
    write(top, "new/file.bin", b"\0\xff");
}

const CHANGED: &str = " M a.txt\nMM b.txt\n D c.txt\n?? new/file.bin\n";

#[test]
fn everything_is_discarded_and_undone() {
    let fx = Fixture::new();
    let mut app = fx.app();
    change(&fx.top);
    assert_eq!(fx.status(), CHANGED);
    let id = chasm_client::new_action_id();
    let action = fx.discard_all(&mut app);
    let first = app.act_as(id, action.clone());
    assert_eq!(done(first.clone()), GitDone::Discarded { files: 4 });
    assert_eq!(fx.status(), "");
    // The same request again changes nothing.
    write(&fx.top, "b.txt", "newer\n");
    assert_eq!(app.act_as(id, action), first);
    assert_eq!(read(&fx.top, "b.txt").as_deref(), Some("newer\n"));

    assert_eq!(fx.state(&mut app).discard, Some(id));
    let undo = fx.act(GitAct::UndoDiscard { discard: id });
    let what = vec!["b.txt".to_owned()];
    assert_eq!(refused(app.act(undo.clone())), GitRefused::Changed { what });
    assert_eq!(fx.status(), " M b.txt\n");
    git(&fx.top, &["checkout", "-q", "b.txt"]);
    assert_eq!(
        done(app.act(undo.clone())),
        GitDone::PutBack {
            files: 4,
            conflicts: vec![],
        }
    );
    assert_eq!(fx.status(), CHANGED);
    assert_eq!(fs::read(fx.top.join("new/file.bin")).unwrap(), b"\0\xff");
    assert_eq!(fx.state(&mut app).discard, None);
    let again = app.act(undo);
    assert!(matches!(
        again,
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    ));
}

#[test]
fn a_file_or_a_hunk_is_discarded_alone() {
    let fx = Fixture::new();
    let mut app = fx.app();
    change(&fx.top);
    let action = fx.discard_files(&mut app, &["b.txt", "new/file.bin"]);
    assert_eq!(done(app.act(action)), GitDone::Discarded { files: 2 });
    assert_eq!(fx.status(), " M a.txt\n D c.txt\n");

    let long: String = (1..=30).map(|n| format!("{n}\n")).collect();
    write(&fx.top, "long.txt", &long);
    commit(&fx.top, "long");
    let edited = long.replace("2\n3\n", "two\n3\n").replace("29\n", "");
    write(&fx.top, "long.txt", &edited);
    let patch = app.fetch(FetchReq::ChangedFile {
        worktree: fx.worktree(),
        scope: chasm_protocol::ChangeScope::Uncommitted {},
        path: "long.txt".into(),
        old_path: None,
        ignore_whitespace: false,
    });
    let Ok(FetchBody::ChangedFile {
        patch: chasm_protocol::FilePatch::Hunks { hunks, .. },
    }) = patch
    else {
        panic!("{patch:?}");
    };
    assert_eq!(hunks.len(), 2, "{hunks:?}");
    let state = fx.state(&mut app);
    let file = (state.files.iter())
        .find(|f| f.path == "long.txt")
        .unwrap()
        .clone();
    let discard = |file: SeenFile, hunk| {
        fx.act(GitAct::Discard {
            head: state.head.clone(),
            branch: state.branch.clone(),
            what: Discard::Hunk {
                file,
                old_path: None,
                hunk,
            },
        })
    };
    let mut other = hunks[1].clone();
    other.new_start += 1;
    let what = vec!["long.txt".to_owned()];
    assert_eq!(
        refused(app.act(discard(file.clone(), other))),
        GitRefused::Changed { what }
    );
    let result = app.act(discard(file, hunks[1].clone()));
    assert_eq!(done(result), GitDone::Discarded { files: 1 });
    let left = long.replace("2\n3\n", "two\n3\n");
    assert_eq!(read(&fx.top, "long.txt"), Some(left));
}

#[test]
fn a_discard_of_what_was_not_seen_is_refused() {
    let fx = Fixture::new();
    let mut app = fx.app();
    change(&fx.top);
    let all = fx.discard_all(&mut app);
    let some = fx.discard_files(&mut app, &["a.txt", "b.txt"]);
    write(&fx.top, "a.txt", "newer\n");
    assert!(matches!(refused(app.act(all)), GitRefused::Changed { .. }));
    let what = vec!["a.txt".to_owned()];
    assert_eq!(refused(app.act(some)), GitRefused::Changed { what });
    // HEAD on another commit, then on another branch.
    let what = || GitRefused::Changed {
        what: vec!["HEAD".into()],
    };
    let action = fx.discard_files(&mut app, &["new/file.bin"]);
    git(&fx.top, &["commit", "-q", "--allow-empty", "-m", "more"]);
    assert_eq!(refused(app.act(action)), what());
    let action = fx.discard_files(&mut app, &["new/file.bin"]);
    git(&fx.top, &["switch", "-q", "-c", "other"]);
    assert_eq!(refused(app.act(action)), what());
    assert!(fx.top.join("new/file.bin").exists());
    // Nor what can't be kept.
    git(&fx.top, &["init", "-q", "nested"]);
    write(&fx.top, "nested/x", "x\n");
    let action = fx.discard_all(&mut app);
    assert!(failure(app.act(action)).contains("a repository of its own"));
    assert_eq!(read(&fx.top, "nested/x").as_deref(), Some("x\n"));
}

#[test]
fn an_agent_at_work_keeps_its_files() {
    let fx = Fixture::with(&[&crate::worktrees::mid_turn()]);
    let mut app = fx.app();
    let session = match app.act(Action::NewSession {
        parent: None,
        harness: Harness::Claude,
        cwd: fx.top.to_string_lossy().into_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}"),
    };
    let result = app.act(Action::Send {
        attachments: Vec::new(),
        session,
        text: "one".into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    wait_until("the agent to work", || {
        let worktree = fx.worktree();
        match app.fetch(FetchReq::InspectWorktree { worktree }) {
            Ok(FetchBody::InspectWorktree { inspection }) => (inspection.agents.iter())
                .any(|a| matches!(a.state, WorktreeAgentState::Working {})),
            other => panic!("{other:?}"),
        }
    });
    change(&fx.top);
    let action = fx.discard_all(&mut app);
    for action in [action, fx.rebase(&mut app)] {
        match app.act(action) {
            ActResult::Rejected {
                reason:
                    Rejection::Busy {
                        reason: BusyReason::Turn {},
                        agent: Some(agent),
                    },
            } => assert_eq!(agent.session, session),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(fx.status(), CHANGED);
}

#[test]
fn a_rebase_puts_uncommitted_changes_back_and_is_undone() {
    let fx = Fixture::new();
    let mut app = fx.app();
    change(&fx.top);
    let before = rev(&fx.top, "HEAD");
    // Without being asked to, it refuses as ever.
    let plain = Action::RebaseWorktree {
        worktree: fx.worktree(),
        onto: None,
        from: None,
        set_aside: None,
    };
    assert!(failure(app.act(plain)).contains("uncommitted changes"));

    let id = chasm_client::new_action_id();
    let action = fx.rebase(&mut app);
    let result = app.act_as(id, action.clone());
    assert_eq!(set_aside(result.clone()), Some(Returned::Back { files: 4 }));
    assert_eq!(app.act_as(id, action), result);
    let both = LINES.replace('1', "one").replace('9', "nine");
    assert_eq!(read(&fx.top, "a.txt"), Some(both));
    assert_eq!(fx.status(), CHANGED);
    assert_eq!(rev(&fx.top, "HEAD~1"), fx.main());

    let state = fx.state(&mut app);
    assert_eq!((state.rebase, state.set_aside), (Some(id), vec![]));
    let undo = fx.act(GitAct::UndoRebase { rebase: id });
    // Not over newer work.
    write(&fx.top, "late.txt", "late\n");
    let what = vec!["late.txt".to_owned()];
    assert_eq!(refused(app.act(undo.clone())), GitRefused::Changed { what });
    fs::remove_file(fx.top.join("late.txt")).unwrap();
    let branch = "topic".to_owned();
    assert_eq!(done(app.act(undo)), undone(branch));
    assert_eq!(rev(&fx.top, "topic"), before);
    assert_eq!(fx.status(), CHANGED);
    assert_eq!(read(&fx.top, "a.txt"), Some(LINES.replace('9', "nine")));
    assert_eq!(fx.state(&mut app).rebase, None);
    assert_eq!(git(&fx.root, &["for-each-ref", "refs/chasm/changes"]), "");
}

fn undone(branch: String) -> GitDone {
    GitDone::RebaseUndone {
        branch,
        set_aside: None,
    }
}

/// Another git that has the index for longer than is waited for, once the
/// branch went back, leaves the changes to be put back: it says so, and
/// putting them back finishes it.
#[test]
fn an_undo_that_cannot_write_the_index_says_the_changes_are_aside() {
    let fx = Fixture::new();
    let mut app = fx.app();
    change(&fx.top);
    let before = rev(&fx.top, "HEAD");
    let id = chasm_client::new_action_id();
    let action = fx.rebase(&mut app);
    set_aside(app.act_as(id, action));
    // git runs it as the reset that takes the branch back ends.
    let own = PathBuf::from(git(&fx.top, &["rev-parse", "--absolute-git-dir"]).trim());
    let lock = own.join("index.lock");
    let hook = fx.root.join(".git/hooks/post-index-change");
    write(
        &fx.root,
        ".git/hooks/post-index-change",
        format!("#!/bin/sh\n[ \"$1\" = 0 ] || : > '{}'\n", lock.display()),
    );
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let undo = fx.act(GitAct::UndoRebase { rebase: id });
    match done(app.act(undo)) {
        GitDone::RebaseUndone {
            branch,
            set_aside: Some(aside),
        } => {
            assert_eq!(branch, "topic");
            let Returned::Kept { message, .. } = *aside else {
                panic!("{aside:?}");
            };
            assert!(message.unwrap().contains("index.lock"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(rev(&fx.top, "topic"), before);
    fs::remove_file(&hook).unwrap();
    fs::remove_file(&lock).unwrap();
    let state = fx.state(&mut app);
    assert_eq!((state.rebase, state.set_aside.len()), (None, 1));
    let back = fx.act(GitAct::PutBack {
        rebase: id,
        conflicts: false,
    });
    assert!(matches!(
        done(app.act(back)),
        GitDone::PutBack { files: 4, .. }
    ));
    assert_eq!(fx.status(), CHANGED);
    assert_eq!(read(&fx.top, "a.txt"), Some(LINES.replace('9', "nine")));
    assert_eq!(fx.state(&mut app).set_aside, []);
}

#[test]
fn a_rebase_isnt_undone_once_head_moved() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let id = chasm_client::new_action_id();
    let action = fx.rebase(&mut app);
    assert_eq!(set_aside(app.act_as(id, action)), None);
    git(&fx.top, &["commit", "-q", "--allow-empty", "-m", "more"]);
    let head = rev(&fx.top, "HEAD");
    let what = vec!["HEAD".to_owned()];
    let undo = fx.act(GitAct::UndoRebase { rebase: id });
    assert_eq!(refused(app.act(undo)), GitRefused::Changed { what });
    assert_eq!(rev(&fx.top, "topic"), head);
}

#[test]
fn a_rebase_of_what_was_not_seen_is_refused() {
    let fx = Fixture::new();
    let mut app = fx.app();
    change(&fx.top);
    let before = rev(&fx.top, "HEAD");
    let action = fx.rebase(&mut app);
    write(&fx.top, "a.txt", "newer\n");
    assert!(matches!(
        refused(app.act(action)),
        GitRefused::Changed { .. }
    ));
    let action = fx.rebase(&mut app);
    git(&fx.root, &["commit", "-q", "--allow-empty", "-m", "more"]);
    let what = vec!["main".to_owned()];
    assert_eq!(refused(app.act(action)), GitRefused::Changed { what });
    assert_eq!(rev(&fx.top, "topic"), before);
    assert_eq!(read(&fx.top, "a.txt").as_deref(), Some("newer\n"));
}

/// Changes that conflict with the commits rebased onto.
fn conflicting(fx: &Fixture, app: &mut App) -> ActionId {
    write(&fx.top, "a.txt", LINES.replace('1', "uno"));
    write(&fx.top, "new.txt", "new\n");
    let id = chasm_client::new_action_id();
    let action = fx.rebase(app);
    let conflicts = vec!["a.txt".to_owned()];
    assert_eq!(
        set_aside(app.act_as(id, action)),
        Some(Returned::Kept {
            conflicts,
            message: None
        })
    );
    assert_eq!(fx.status(), "");
    assert_eq!(rev(&fx.top, "HEAD~1"), fx.main());
    let state = fx.state(app);
    assert_eq!(state.set_aside.len(), 1);
    assert_eq!(state.set_aside[0].rebase, id);
    assert_eq!(state.set_aside[0].files, ["a.txt", "new.txt"]);
    id
}

#[test]
fn changes_that_conflict_stay_aside_until_asked_for() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let id = conflicting(&fx, &mut app);
    let put_back = |conflicts| {
        fx.act(GitAct::PutBack {
            rebase: id,
            conflicts,
        })
    };
    let files = vec!["a.txt".to_owned()];
    assert_eq!(
        refused(app.act(put_back(false))),
        GitRefused::Conflicts {
            files: files.clone()
        }
    );
    // Nor over other changes to the same file.
    write(&fx.top, "a.txt", "mine\n");
    assert!(failure(app.act(put_back(true))).contains("a.txt has other changes"));
    assert_eq!(read(&fx.top, "a.txt").as_deref(), Some("mine\n"));
    git(&fx.top, &["checkout", "-q", "a.txt"]);
    assert_eq!(
        done(app.act(put_back(true))),
        GitDone::PutBack {
            files: 2,
            conflicts: files
        }
    );
    let text = read(&fx.top, "a.txt").unwrap();
    assert!(text.contains("<<<<<<<") && text.contains("uno"), "{text}");
    assert_eq!(read(&fx.top, "new.txt").as_deref(), Some("new\n"));
    assert_eq!(fx.state(&mut app).set_aside, []);
}

#[test]
fn undoing_a_rebase_brings_back_the_changes_it_left_aside() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let before = rev(&fx.top, "topic");
    let id = conflicting(&fx, &mut app);
    let branch = "topic".to_owned();
    let undo = fx.act(GitAct::UndoRebase { rebase: id });
    assert_eq!(done(app.act(undo)), undone(branch));
    assert_eq!(rev(&fx.top, "topic"), before);
    assert_eq!(fx.status(), " M a.txt\n?? new.txt\n");
    assert_eq!(read(&fx.top, "a.txt"), Some(LINES.replace('1', "uno")));
}

/// A rebase stopped on a conflict in `a.txt`, with changes set aside.
fn stop(fx: &Fixture, app: &mut App) -> (ActionId, String) {
    write(&fx.top, "a.txt", LINES.replace('1', "uno"));
    commit(&fx.top, "conflicts");
    let before = rev(&fx.top, "HEAD");
    write(&fx.top, "b.txt", "mine\n");
    write(&fx.top, "new.txt", "new\n");
    let id = chasm_client::new_action_id();
    let action = fx.rebase(app);
    match app.act_as(id, action) {
        ActResult::Rejected {
            reason:
                Rejection::RebaseStopped {
                    conflicts,
                    set_aside: true,
                    onto,
                },
        } => assert_eq!((onto.as_str(), conflicts), ("main", vec!["a.txt".into()])),
        other => panic!("{other:?}"),
    }
    (id, before)
}

#[test]
fn a_stopped_rebase_goes_on_once_resolved_and_can_be_undone() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let (id, before) = stop(&fx, &mut app);
    let go_on = |app: &mut App| {
        let version = fx.state(app).version;
        fx.act(GitAct::ContinueRebase { version })
    };
    let action = go_on(&mut app);
    let files = vec!["a.txt".to_owned()];
    assert_eq!(refused(app.act(action)), GitRefused::Conflicts { files });
    write(&fx.top, "a.txt", LINES.replace('1', "both"));
    let action = go_on(&mut app);
    write(&fx.top, "a.txt", LINES.replace('1', "BOTH"));
    assert!(matches!(
        refused(app.act(action)),
        GitRefused::Changed { .. }
    ));
    let action = go_on(&mut app);
    assert_eq!(
        set_aside(app.act(action)),
        Some(Returned::Back { files: 2 })
    );
    assert_eq!(fx.status(), " M b.txt\n?? new.txt\n");
    assert_eq!(
        git(&fx.top, &["show", "HEAD:a.txt"]),
        LINES.replace('1', "BOTH")
    );
    assert_eq!(fx.state(&mut app).rebase, Some(id));
    let branch = "topic".to_owned();
    let undo = fx.act(GitAct::UndoRebase { rebase: id });
    assert_eq!(done(app.act(undo)), undone(branch));
    assert_eq!(rev(&fx.top, "topic"), before);
    assert_eq!(fx.status(), " M b.txt\n?? new.txt\n");
}

fn abort(fx: &Fixture, app: &mut App) -> Action {
    let version = fx.state(app).version;
    fx.act(GitAct::AbortRebase { version })
}

#[test]
fn an_abort_puts_the_branch_and_the_changes_back() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let (_, before) = stop(&fx, &mut app);
    write(&fx.top, "a.txt", "half resolved\n");
    let action = abort(&fx, &mut app);
    let result = done(app.act(action));
    let GitDone::RebaseAborted {
        set_aside, kept, ..
    } = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(set_aside, Some(Box::new(Returned::Back { files: 2 })));
    assert_eq!(rev(&fx.top, "topic"), before);
    assert_eq!(fx.status(), " M b.txt\n?? new.txt\n");
    let half = git(&fx.top, &["show", &format!("{kept}:a.txt")]);
    assert_eq!(half, "half resolved\n");
    let action = abort(&fx, &mut app);
    assert!(failure(app.act(action)).contains("no rebase is in progress"));
}

#[test]
fn a_rebase_started_elsewhere_is_continued_and_aborted_too() {
    let fx = Fixture::new();
    let mut app = fx.app();
    write(&fx.top, "a.txt", LINES.replace('1', "uno"));
    commit(&fx.top, "conflicts");
    let before = rev(&fx.top, "HEAD");
    let start = || {
        let out = (Command::new("git").current_dir(&fx.top))
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "rebase",
                "main",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success());
    };
    start();
    // A discard waits for its end.
    let action = fx.discard_all(&mut app);
    assert!(failure(app.act(action)).contains("in progress"));
    let action = abort(&fx, &mut app);
    let result = done(app.act(action));
    assert!(
        matches!(
            &result,
            GitDone::RebaseAborted {
                set_aside: None,
                ..
            }
        ),
        "{result:?}"
    );
    assert_eq!(rev(&fx.top, "topic"), before);
    start();
    write(&fx.top, "a.txt", LINES.replace('1', "both"));
    let version = fx.state(&mut app).version;
    let result = app.act(fx.act(GitAct::ContinueRebase { version }));
    assert_eq!(set_aside(result), None);
    assert_eq!(rev(&fx.top, "HEAD~2"), fx.main());
}

#[test]
fn changes_wait_for_a_rebase_finished_in_a_terminal() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let (id, _) = stop(&fx, &mut app);
    write(&fx.top, "a.txt", LINES.replace('1', "both"));
    git(&fx.top, &["add", "a.txt"]);
    git(&fx.top, &["-c", "core.editor=true", "rebase", "--continue"]);
    assert_eq!(fx.status(), "");
    assert_eq!(fx.state(&mut app).set_aside[0].rebase, id);
    let action = fx.act(GitAct::PutBack {
        rebase: id,
        conflicts: false,
    });
    assert!(matches!(
        done(app.act(action)),
        GitDone::PutBack { files: 2, .. }
    ));
    assert_eq!(fx.status(), " M b.txt\n?? new.txt\n");
}

/// A bare repository the fixture calls `origin`.
fn origin(fx: &Fixture) -> PathBuf {
    let bare = fx.dir.join("origin.git");
    let to = bare.to_str().unwrap();
    git(&fx.dir, &["init", "-q", "--bare", "-b", "main", to]);
    git(&fx.root, &["remote", "add", "origin", to]);
    bare
}

fn push(fx: &Fixture, at: Option<&str>, replace: bool) -> Action {
    fx.act(GitAct::Push {
        branch: "topic".into(),
        head: rev(&fx.top, "HEAD"),
        to: SeenRemote {
            remote: "origin".into(),
            branch: "topic".into(),
            commit: at.map(str::to_owned),
        },
        replace,
    })
}

#[test]
fn a_branch_is_pushed_and_replaced_only_as_seen() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let bare = origin(&fx);
    assert_eq!(fx.state(&mut app).first_remote.as_deref(), Some("origin"));
    let pushed = |upstream| GitDone::Pushed {
        remote: "origin".into(),
        branch: "topic".into(),
        upstream,
    };
    assert_eq!(done(app.act(push(&fx, None, false))), pushed(true));
    let first = rev(&fx.top, "HEAD");
    assert_eq!(rev(&bare, "topic"), first);
    assert_eq!(fx.state(&mut app).first_remote, None);

    git(&fx.top, &["commit", "-q", "--amend", "-m", "again"]);
    let why = GitRefused::Push(PushRefused::Replaces {});
    assert_eq!(refused(app.act(push(&fx, Some(&first), false))), why);
    let result = app.act(push(&fx, Some(&first), true));
    assert_eq!(done(result), pushed(false));
    let second = rev(&fx.top, "HEAD");
    assert_eq!(rev(&bare, "topic"), second);

    // Someone pushes in between.
    let clone = fx.dir.join("clone");
    let (from, to) = (bare.to_str().unwrap(), clone.to_str().unwrap());
    git(&fx.dir, &["clone", "-q", "-b", "topic", from, to]);
    write(&clone, "theirs.txt", "t\n");
    commit(&clone, "theirs");
    git(&clone, &["push", "-q"]);
    let theirs = rev(&clone, "HEAD");
    git(&fx.top, &["commit", "-q", "--amend", "-m", "mine"]);
    let why = GitRefused::Push(PushRefused::Moved {
        commit: Some(theirs.clone()),
    });
    assert_eq!(refused(app.act(push(&fx, Some(&second), true))), why);
    assert_eq!(rev(&bare, "topic"), theirs);
    // A commit that wasn't seen isn't sent.
    let action = push(&fx, Some(&theirs), true);
    git(&fx.top, &["commit", "-q", "--amend", "-m", "newer"]);
    let what = vec!["HEAD".to_owned()];
    assert_eq!(refused(app.act(action)), GitRefused::Changed { what });
    assert_eq!(rev(&bare, "topic"), theirs);
}

#[test]
fn a_branch_is_made_at_a_detached_head() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let create = |head: &str| {
        fx.act(GitAct::CreateBranch {
            name: "fresh".into(),
            head: head.into(),
        })
    };
    let head = rev(&fx.top, "HEAD");
    let what = vec!["HEAD".to_owned()];
    let moved = GitRefused::Changed { what };
    assert_eq!(refused(app.act(create(&head))), moved);
    git(&fx.top, &["checkout", "-q", "--detach"]);
    assert_eq!(refused(app.act(create(&fx.main()))), moved);
    let name = "fresh".to_owned();
    assert_eq!(
        done(app.act(create(&head))),
        GitDone::BranchCreated { name }
    );
    assert_eq!(fx.state(&mut app).branch.as_deref(), Some("fresh"));
}

/// chasmd dies at each point of a discard; the next has it done, or as if
/// it was never asked for, and answers the same request.
#[test]
fn a_discard_cut_short_ends_whole() {
    let mut fx = Fixture::new();
    for (point, happened) in [
        ("git-begun", false),
        ("git-kept", true),
        ("put-After-discard", true),
        ("git-put", true),
    ] {
        change(&fx.top);
        fx.dying_at(point);
        let mut app = fx.app();
        let action = fx.discard_all(&mut app);
        let id = fx.crash(app, &action, |_| {});
        assert_eq!(fx.running(), 0, "{point}");
        assert_eq!(fx.status(), if happened { "" } else { CHANGED }, "{point}");
        let mut app = fx.app();
        let result = app.act_as(id, action);
        assert_eq!(done(result), GitDone::Discarded { files: 4 }, "{point}");
        assert_eq!(fx.status(), "", "{point}");
        let undo = fx.act(GitAct::UndoDiscard { discard: id });
        done(app.act(undo));
        assert_eq!(fx.status(), CHANGED, "{point}");
        git(&fx.top, &["reset", "-q", "--hard"]);
        git(&fx.top, &["clean", "-qfd"]);
    }
}

#[test]
fn a_discard_cut_short_leaves_what_was_written_since() {
    let mut fx = Fixture::new();
    change(&fx.top);
    fx.dying_at("put-After-discard");
    let mut app = fx.app();
    let action = fx.discard_all(&mut app);
    let id = fx.crash(app, &action, |fx| write(&fx.top, "b.txt", "newer\n"));
    assert_eq!(read(&fx.top, "b.txt").as_deref(), Some("newer\n"));
    let mut app = fx.app();
    done(app.act_as(id, action));
    assert_eq!(read(&fx.top, "b.txt").as_deref(), Some("newer\n"));
}

#[test]
fn an_undo_cut_short_is_finished() {
    let mut fx = Fixture::new();
    for point in ["put-Before-discard", "git-put"] {
        change(&fx.top);
        let mut app = fx.app();
        let discard = chasm_client::new_action_id();
        let action = fx.discard_all(&mut app);
        done(app.act_as(discard, action));
        drop(app);
        fx.dying_at(point);
        let undo = fx.act(GitAct::UndoDiscard { discard });
        let id = fx.crash(fx.app(), &undo, |_| {});
        assert_eq!(
            (fx.running(), fx.status().as_str()),
            (0, CHANGED),
            "{point}"
        );
        let again = done(fx.app().act_as(id, undo));
        assert!(matches!(again, GitDone::PutBack { files: 4, .. }));
        git(&fx.top, &["reset", "-q", "--hard"]);
        git(&fx.top, &["clean", "-qfd"]);
    }
}

/// Wherever a rebase is cut short, the changes are in the files after it:
/// on the commits from before if git hadn't begun, else on the rebased.
#[test]
fn a_rebase_cut_short_never_loses_changes() {
    let mut fx = Fixture::new();
    let before = rev(&fx.top, "HEAD");
    for (point, rebased) in [
        ("git-kept", false),
        ("put-After-aside", false),
        ("git-put", false),
        ("git-rebased", true),
        ("git-putting-back", true),
        ("git-back-kept", true),
        ("put-After-back", true),
        ("git-back-put", true),
    ] {
        change(&fx.top);
        fx.dying_at(point);
        let mut app = fx.app();
        let action = fx.rebase(&mut app);
        let id = fx.crash(app, &action, |_| {});
        assert_eq!(
            (fx.running(), fx.status().as_str()),
            (0, CHANGED),
            "{point}"
        );
        let head = rev(&fx.top, "topic");
        assert_eq!(head != before, rebased, "{point}");
        let mut app = fx.app();
        let again = app.act_as(id, action);
        // Before a file was written they are all as seen, and it goes ahead.
        if rebased || point == "git-kept" {
            assert!(
                matches!(set_aside(again), Some(Returned::Back { .. })),
                "{point}"
            );
            let undo = fx.act(GitAct::UndoRebase { rebase: id });
            done(app.act(undo));
            assert_eq!(rev(&fx.top, "topic"), before, "{point}");
            assert_eq!(fx.status(), CHANGED, "{point}");
        } else {
            // The files were written again, so they aren't as seen.
            assert!(matches!(refused(again), GitRefused::Changed { .. }));
        }
        git(&fx.top, &["reset", "-q", "--hard"]);
        git(&fx.top, &["clean", "-qfd"]);
    }
}

#[test]
fn undoing_a_rebase_cut_short_is_finished() {
    let mut fx = Fixture::new();
    let before = rev(&fx.top, "HEAD");
    for point in [
        "git-begun",
        "put-Before-back",
        "git-out",
        "git-moved",
        "put-Before-aside",
    ] {
        change(&fx.top);
        let mut app = fx.app();
        let rebase = chasm_client::new_action_id();
        let action = fx.rebase(&mut app);
        set_aside(app.act_as(rebase, action));
        drop(app);
        fx.dying_at(point);
        let undo = fx.act(GitAct::UndoRebase { rebase });
        let id = fx.crash(fx.app(), &undo, |_| {});
        assert_eq!(
            (fx.running(), fx.status().as_str()),
            (0, CHANGED),
            "{point}"
        );
        assert_eq!(rev(&fx.top, "topic"), before, "{point}");
        assert_eq!(read(&fx.top, "a.txt"), Some(LINES.replace('9', "nine")));
        let branch = "topic".to_owned();
        let again = done(fx.app().act_as(id, undo));
        assert_eq!(again, undone(branch), "{point}");
        git(&fx.top, &["reset", "-q", "--hard"]);
        git(&fx.top, &["clean", "-qfd"]);
    }
}

#[test]
fn a_stopped_rebase_cut_short_goes_on_or_aborts_once() {
    // Before git goes on: still stopped, resolved as it was.
    for point in ["git-begun", "git-rebased", "git-back-kept"] {
        let mut fx = Fixture::new();
        let mut app = fx.app();
        stop(&fx, &mut app);
        drop(app);
        write(&fx.top, "a.txt", LINES.replace('1', "both"));
        fx.dying_at(point);
        let mut app = fx.app();
        let version = fx.state(&mut app).version;
        let action = fx.act(GitAct::ContinueRebase { version });
        let id = fx.crash(app, &action, |_| {});
        assert_eq!(fx.running(), 0, "{point}");
        let mut app = fx.app();
        let again = app.act_as(id, action);
        if point == "git-begun" {
            let ActResult::Rejected {
                reason: Rejection::RebaseStopped { .. },
            } = again
            else {
                panic!("{again:?}");
            };
            assert_eq!(read(&fx.top, "a.txt"), Some(LINES.replace('1', "both")));
            let version = fx.state(&mut app).version;
            let action = fx.act(GitAct::ContinueRebase { version });
            set_aside(app.act(action));
        } else {
            assert_eq!(
                set_aside(again),
                Some(Returned::Back { files: 2 }),
                "{point}"
            );
        }
        assert_eq!(fx.status(), " M b.txt\n?? new.txt\n", "{point}");
    }
    for point in ["git-kept", "git-aborted", "put-Before-aside"] {
        let mut fx = Fixture::new();
        let mut app = fx.app();
        let (_, before) = stop(&fx, &mut app);
        drop(app);
        fx.dying_at(point);
        let mut app = fx.app();
        let action = abort(&fx, &mut app);
        let id = fx.crash(app, &action, |_| {});
        assert_eq!(fx.running(), 0, "{point}");
        let again = done(fx.app().act_as(id, action));
        assert!(matches!(again, GitDone::RebaseAborted { .. }), "{again:?}");
        assert_eq!(rev(&fx.top, "topic"), before, "{point}");
        assert_eq!(fx.status(), " M b.txt\n?? new.txt\n", "{point}");
    }
}

/// Putting changes back on request ends whole wherever it is cut short: not
/// begun and refused for its conflict, or in the files with its markers.
#[test]
fn putting_changes_back_cut_short_never_loses_them() {
    for (point, put) in [
        ("git-putting-back", false),
        ("git-back-kept", true),
        ("put-After-back", true),
        ("git-back-put", true),
    ] {
        let mut fx = Fixture::new();
        let mut app = fx.app();
        let rebase = conflicting(&fx, &mut app);
        drop(app);
        fx.dying_at(point);
        let action = fx.act(GitAct::PutBack {
            rebase,
            conflicts: true,
        });
        let id = fx.crash(fx.app(), &action, |_| {});
        assert_eq!(fx.running(), 0, "{point}");
        let mut app = fx.app();
        let files = vec!["a.txt".to_owned()];
        let again = app.act_as(id, action.clone());
        if put {
            let conflicts = files.clone();
            let back = GitDone::PutBack {
                files: 2,
                conflicts,
            };
            assert_eq!(done(again), back, "{point}");
        } else {
            assert_eq!(refused(again), GitRefused::Conflicts { files }, "{point}");
            assert_eq!(fx.status(), "", "{point}");
            assert_eq!(fx.state(&mut app).set_aside[0].rebase, rebase, "{point}");
            done(app.act(action));
        }
        let text = read(&fx.top, "a.txt").unwrap();
        assert!(text.contains("<<<<<<<") && text.contains("uno"), "{text}");
        assert_eq!(read(&fx.top, "new.txt").as_deref(), Some("new\n"));
        assert_eq!(fx.state(&mut app).set_aside, [], "{point}");
    }
    // Without a conflict it is finished from wherever it was.
    for point in ["git-putting-back", "git-back-kept", "put-After-back"] {
        let mut fx = Fixture::new();
        let mut app = fx.app();
        let (rebase, _) = stop(&fx, &mut app);
        drop(app);
        write(&fx.top, "a.txt", LINES.replace('1', "both"));
        git(&fx.top, &["add", "a.txt"]);
        git(&fx.top, &["-c", "core.editor=true", "rebase", "--continue"]);
        fx.dying_at(point);
        let action = fx.act(GitAct::PutBack {
            rebase,
            conflicts: false,
        });
        let id = fx.crash(fx.app(), &action, |_| {});
        assert_eq!(fx.status(), " M b.txt\n?? new.txt\n", "{point}");
        let again = done(fx.app().act_as(id, action));
        assert!(
            matches!(&again, GitDone::PutBack { files: 2, conflicts } if conflicts.is_empty()),
            "{point}: {again:?}"
        );
    }
}

#[test]
fn an_inspection_names_changes_still_set_aside() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let inspect = |app: &mut App| {
        let worktree = fx.worktree();
        match app.fetch(FetchReq::InspectWorktree { worktree }) {
            Ok(FetchBody::InspectWorktree { inspection }) => inspection,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(inspect(&mut app).set_aside, Vec::<String>::new());
    let rebase = conflicting(&fx, &mut app);
    let found = inspect(&mut app);
    assert_eq!(found.set_aside, ["a.txt", "new.txt"]);
    assert!(found.holds.contains(&Hold::SetAside { files: 2 }));
    assert!(found.impact(false).needs_confirmation());
    done(app.act(fx.act(GitAct::PutBack {
        rebase,
        conflicts: true,
    })));
    assert_eq!(inspect(&mut app).set_aside, Vec::<String>::new());
}

#[test]
fn a_push_or_branch_cut_short_is_answered_as_done() {
    let mut fx = Fixture::new();
    let bare = origin(&fx);
    fx.dying_at("git-pushed");
    let action = push(&fx, None, false);
    let id = fx.crash(fx.app(), &action, |_| {});
    assert_eq!(rev(&bare, "topic"), rev(&fx.top, "HEAD"));
    let refused_or_done = fx.app().act_as(id, action);
    assert!(
        matches!(done(refused_or_done), GitDone::Pushed { .. }),
        "pushed already"
    );

    git(&fx.top, &["checkout", "-q", "--detach"]);
    fx.dying_at("git-branched");
    let action = fx.act(GitAct::CreateBranch {
        name: "fresh".into(),
        head: rev(&fx.top, "HEAD"),
    });
    let id = fx.crash(fx.app(), &action, |_| {});
    let name = "fresh".to_owned();
    let again = done(fx.app().act_as(id, action));
    assert_eq!(again, GitDone::BranchCreated { name });
}

/// Every kind of file goes and comes back byte for byte, a submodule at
/// another commit too, while one with changes of its own stops it.
#[test]
fn links_modes_renames_and_submodules_come_back() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fx = Fixture::new();
    let mut app = fx.app();
    let other = fx.dir.join("other");
    fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    write(&other, "s.txt", "s\n");
    commit(&other, "one");
    let first = rev(&other, "HEAD");
    git(&other, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let allow = "protocol.file.allow=always";
    let from = other.to_str().unwrap();
    git(
        &fx.top,
        &["-c", allow, "submodule", "add", "-q", from, "sub"],
    );
    symlink("b.txt", fx.top.join("link")).unwrap();
    write(&fx.top, "run.sh", "#!/bin/sh\n");
    commit(&fx.top, "kinds");

    let sub = fx.top.join("sub");
    git(&sub, &["checkout", "-q", &first]);
    fs::remove_file(fx.top.join("link")).unwrap();
    symlink("nowhere", fx.top.join("link")).unwrap();
    let mode = fs::Permissions::from_mode(0o755);
    fs::set_permissions(fx.top.join("run.sh"), mode).unwrap();
    git(&fx.top, &["mv", "b.txt", "moved.txt"]);
    let was = git(&fx.top, &["status", "--porcelain=v2"]);
    let id = chasm_client::new_action_id();
    let action = fx.discard_all(&mut app);
    assert_eq!(
        done(app.act_as(id, action)),
        GitDone::Discarded { files: 5 }
    );
    assert_eq!(fx.status(), "");
    assert_eq!(read(&fx.top, "b.txt").as_deref(), Some("b\n"));
    done(app.act(fx.act(GitAct::UndoDiscard { discard: id })));
    assert_eq!(git(&fx.top, &["status", "--porcelain=v2"]), was);
    assert_eq!(rev(&sub, "HEAD"), first);
    let link = fs::read_link(fx.top.join("link")).unwrap();
    assert_eq!(link, Path::new("nowhere"));

    write(&sub, "s.txt", "own\n");
    let action = fx.discard_all(&mut app);
    assert!(failure(app.act(action)).contains("changes of its own"));
    assert_eq!(read(&sub, "s.txt").as_deref(), Some("own\n"));
    assert_eq!(rev(&sub, "HEAD"), first);
}

/// Copies go after a month, unless they are changes a rebase set aside and
/// never put back.
#[test]
fn old_copies_are_pruned_but_never_changes_still_aside() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let month_ago = |id: &mut ActionId| {
        let old = chasm_core::clock::now_ms() - 31 * 24 * 60 * 60 * 1000;
        *id = ActionId(ulid::Ulid::from_parts(old as u64, id.0.random()));
    };
    change(&fx.top);
    let (mut discard, mut rebase) = (chasm_client::new_action_id(), chasm_client::new_action_id());
    let recent = chasm_client::new_action_id();
    month_ago(&mut discard);
    month_ago(&mut rebase);
    let action = fx.discard_all(&mut app);
    done(app.act_as(discard, action));
    change(&fx.top);
    let action = fx.discard_all(&mut app);
    done(app.act_as(recent, action));
    write(&fx.top, "a.txt", LINES.replace('1', "uno"));
    let action = fx.rebase(&mut app);
    set_aside(app.act_as(rebase, action));
    (fx.live.env.db())
        .execute(
            "UPDATE git_ops SET created_at = 1 WHERE action_id < ?1",
            [recent.to_string()],
        )
        .unwrap();
    fx.live.ctl(Ctl::Prune);
    let refs = git(
        &fx.root,
        &["for-each-ref", "--format=%(refname)", "refs/chasm/changes"],
    );
    let mut refs: Vec<&str> = refs.lines().collect();
    refs.sort();
    let mut kept = vec![
        format!("refs/chasm/changes/{rebase}-aside"),
        format!("refs/chasm/changes/{recent}-discard"),
    ];
    kept.sort();
    assert_eq!(refs, kept);
    assert_eq!(fx.state(&mut app).set_aside[0].rebase, rebase);
}
