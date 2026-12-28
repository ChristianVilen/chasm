//! A project whose git, or whose disk, doesn't answer: it holds up neither
//! the other projects nor what the app shows of them.

use crate::support;

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{TopicHandle, View};
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchReq, ProjectId, Rejection, Row, Topic, WorktreeRef,
};
use support::app::App;
use support::live::{Live, link_script};
use support::{alive, wait_until};

/// What a project has to answer, and what the rest may take beside it on a
/// busy machine.
const LIMIT: Duration = Duration::from_secs(1);
const LIMIT_MS: (&str, &str) = ("CHASM_TEST_ASK_LIMIT_MS", "1000");
const SLACK: Duration = Duration::from_secs(4);

struct Fixture {
    live: Live,
    /// Two projects, `well` and `stuck`, each with a linked worktree.
    well: PathBuf,
    stuck: PathBuf,
    bin: PathBuf,
    _repos: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn linked(root: &Path) -> PathBuf {
    let name = root.file_name().unwrap().to_str().unwrap();
    root.with_file_name(format!("{name}-feat"))
}

impl Fixture {
    fn new() -> Self {
        let repos = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(repos.path()).unwrap();
        let bin = base.join("bin");
        fs::create_dir(&bin).unwrap();
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        // In a directory `git.hang` names, git ignores SIGTERM and goes on
        // only once that file is gone.
        link_script(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\n\
                 if test -e \"$0.hang\"; then\n\
                 IFS= read -r at < \"$0.hang\"\n\
                 case \"$2\" in \"$at\"*)\n\
                 trap '' TERM\n\
                 case \"$*\" in *'worktree list'*|*--git-common-dir)\n\
                 echo $$ >> \"$0.hung\";; esac\n\
                 while test -e \"$0.hang\"; do sleep 0.05; done;; esac; fi\n\
                 exec '{}' \"$@\"\n",
                String::from_utf8(real.stdout).unwrap().trim()
            ),
        );
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let live = Live::with_vars(
            &["### respond\n"; 8],
            &[("PATH", Box::leak(path.into_boxed_str())), LIMIT_MS],
        );
        let [well, stuck] = ["well", "stuck"].map(|name| {
            let root = base.join(name);
            fs::create_dir(&root).unwrap();
            git(&root, &["init", "-q", "-b", "main"]);
            git(&root, &["commit", "-q", "--allow-empty", "-m", "init"]);
            let feat = linked(&root);
            let add = ["worktree", "add", "-q", "-b", "feat"];
            git(&root, &[&add[..], &[feat.to_str().unwrap()]].concat());
            fs::create_dir(root.join("sub")).unwrap();
            root
        });
        let fx = Self {
            live,
            well,
            stuck,
            bin,
            _repos: repos,
        };
        fx.add(&fx.well);
        fx.add(&fx.stuck);
        fx
    }

    fn add(&self, root: &Path) -> ProjectId {
        let added = self.live.ctl(Ctl::ProjectAdd {
            path: root.to_owned(),
            name: None,
        });
        match added {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        }
    }

    fn hang(&self) {
        let at = format!("{}\n", self.stuck.display());
        fs::write(self.bin.join("git.hang"), at).unwrap();
    }

    fn answer(&self) {
        fs::remove_file(self.bin.join("git.hang")).unwrap();
    }

    /// The gits asked for worktrees that hung, by pid.
    fn hung(&self) -> Vec<i32> {
        fs::read_to_string(self.bin.join("git.hung"))
            .unwrap_or_default()
            .lines()
            .map(|pid| pid.parse().unwrap())
            .collect()
    }

    fn target(&self, caller: &Path) -> Result<PathBuf, String> {
        let request = Ctl::ResolveTarget {
            worktree: None,
            caller: caller.to_owned(),
            launch: None,
        };
        match self.live.ctl(request) {
            Response::TargetResolved { worktree, .. } => Ok(worktree.path.into()),
            Response::Error(e) => Err(e),
            other => panic!("{other:?}"),
        }
    }
}

/// How many worktrees the index lists under `root`'s name; `None` if they
/// weren't read.
fn told(app: &App, index: TopicHandle, root: &Path) -> Option<usize> {
    let View::Index(rows) = &app.store.get(index)?.view else {
        return None;
    };
    let project = rows.values().find_map(|r| match r {
        Row::Project(p) if Path::new(&p.root) == root => Some(p),
        _ => None,
    })?;
    let listed = (rows.values())
        .filter(|r| matches!(r, Row::Worktree(w) if w.project == project.id))
        .count();
    (!project.worktrees_unread).then_some(listed)
}

#[test]
fn a_git_that_hangs_hinders_only_its_own_project() {
    let fx = Fixture::new();
    let mut app = App::new(&fx.live);
    let well = fx.add(&fx.well);
    let stuck = fx.add(&fx.stuck);
    fx.hang();

    let start = Instant::now();
    assert_eq!(fx.target(&fx.well), Ok(fx.well.clone()));
    let first = start.elapsed();
    assert!(first < LIMIT + SLACK, "{first:?}");
    // Known not to answer, it isn't given as long again.
    let start = Instant::now();
    assert_eq!(fx.target(&linked(&fx.well)), Ok(linked(&fx.well)));
    let second = start.elapsed();
    assert!(second < SLACK, "{second:?}");

    let start = Instant::now();
    let session = fx.live.ctl(Ctl::SessionNew {
        cwd: linked(&fx.well),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    });
    assert!(
        matches!(session, Response::SessionStarted { .. }),
        "{session:?}"
    );
    let shell = app.act(Action::CreateShell {
        worktree: WorktreeRef {
            project: well,
            path: fx.well.to_str().unwrap().into(),
        },
    });
    assert!(matches!(shell, ActResult::Done { .. }), "{shell:?}");
    assert!(start.elapsed() < LIMIT + SLACK, "{:?}", start.elapsed());

    let why = format!("cannot list the worktrees of {}: ", fx.stuck.display());
    for dir in [fx.stuck.clone(), fx.stuck.join("sub"), linked(&fx.stuck)] {
        let e = fx.target(&dir).unwrap_err();
        assert!(e.starts_with(&why), "{}: {e}", dir.display());
    }
    let session = fx.live.ctl(Ctl::SessionNew {
        cwd: linked(&fx.stuck),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    });
    assert!(
        matches!(&session, Response::Error(e) if e.starts_with(&why)),
        "{session:?}"
    );
    let shell = app.act(Action::CreateShell {
        worktree: WorktreeRef {
            project: stuck.clone(),
            path: linked(&fx.stuck).join("elsewhere").to_str().unwrap().into(),
        },
    });
    assert!(
        matches!(&shell, ActResult::Rejected { reason: Rejection::Internal { message } }
            if message.starts_with(&why)),
        "{shell:?}"
    );
    match app.fetch(FetchReq::CleanupCandidates { project: None }) {
        Ok(FetchBody::CleanupCandidates { rows, failed }) => {
            assert_eq!(rows.len(), 1);
            let [(of, why)] = &failed[..] else {
                panic!("{failed:?}")
            };
            assert_eq!(*of, stuck);
            assert!(why.contains("too long"), "{why}");
        }
        other => panic!("{other:?}"),
    }

    fx.answer();
    wait_until("the project to answer again", || {
        fx.target(&fx.stuck) == Ok(fx.stuck.clone())
    });
    assert_eq!(fx.target(&linked(&fx.stuck)), Ok(linked(&fx.stuck)));
}

/// However often it is asked for its worktrees, a project has a git or two
/// running at a time, and those that hang are killed and reaped.
#[test]
fn hung_gits_dont_pile_up() {
    let fx = Fixture::new();
    fx.hang();
    let running = |pids: &[i32]| {
        // A zombie counts: it wasn't reaped.
        let there = |pid: &&i32| unsafe { libc::kill(**pid, 0) } == 0;
        pids.iter().filter(there).count()
    };
    let until = Instant::now() + 2 * LIMIT;
    while Instant::now() < until {
        assert_eq!(fx.target(&fx.well), Ok(fx.well.clone()));
        fx.live.ctl(Ctl::ProjectRefresh);
        let hung = fx.hung();
        // One for the command, one for the sidebar.
        assert!(running(&hung) <= 2, "{hung:?}");
    }
    let hung = fx.hung();
    assert!(!hung.is_empty());
    // Killed, not let go: the fake git still hangs.
    wait_until("the gits to be reaped", || running(&hung) == 0);
    assert!(hung.iter().all(|pid| !alive(*pid)));
    fx.answer();
}

#[test]
fn the_sidebar_keeps_a_project_that_hangs_and_goes_on_with_the_others() {
    let mut fx = Fixture::new();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    app.wait("both projects", |app| {
        told(app, index, &fx.well) == Some(2) && told(app, index, &fx.stuck) == Some(2)
    });

    // Its worktrees stay while it hangs, and others' come and go.
    fx.hang();
    fx.live.ctl(Ctl::ProjectRefresh);
    let add = ["worktree", "add", "-q", "-b", "more", "../more"];
    let start = Instant::now();
    git(&fx.well, &add);
    app.wait("the new worktree", |app| {
        assert_eq!(told(app, index, &fx.stuck), Some(2));
        told(app, index, &fx.well) == Some(3)
    });
    assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());
    wait_until("the refresh to be given up", || {
        fx.live.log().contains("cannot read a project")
    });
    let e = fx.live.ctl(Ctl::ProjectAdd {
        path: fx.stuck.clone(),
        name: None,
    });
    assert!(
        matches!(&e, Response::Error(e) if e.contains("doesn't answer")),
        "{e:?}"
    );
    app.wait("anything", |_| true);
    assert_eq!(told(&app, index, &fx.stuck), Some(2));
    drop(app);

    // A chasmd that starts while it hangs lists the others.
    fx.live.kill9();
    fx.live.start();
    let mut app = App::new(&fx.live);
    let index = app.subscribe(Topic::Index {});
    let start = Instant::now();
    app.wait("the others", |app| told(app, index, &fx.well) == Some(3));
    assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());
    assert_ne!(told(&app, index, &fx.stuck), Some(2));

    // And reads it by itself once it answers.
    fx.answer();
    app.wait("the project that hung", |app| {
        told(app, index, &fx.stuck) == Some(2)
    });
}

/// Reading a file on a dead drive never returns, and no signal ends it, as
/// opening a pipe nobody writes to does.
#[test]
fn a_read_that_never_returns_holds_up_no_other_project() {
    let fx = Fixture::new();
    let feat = linked(&fx.stuck);
    let link = feat.join(".git");
    let text = fs::read(&link).unwrap();
    fs::remove_file(&link).unwrap();
    let made = Command::new("mkfifo").arg(&link).status().unwrap();
    assert!(made.success());

    let project_of = |path: &Path| match fx.live.ctl(Ctl::ProjectOf { path: path.into() }) {
        Response::ProjectIs { project_id } => Ok(ProjectId(project_id)),
        Response::Error(e) => Err(e),
        other => panic!("{other:?}"),
    };
    let e = project_of(&feat).unwrap_err();
    assert!(e.contains("doesn't answer"), "{e}");
    let start = Instant::now();
    // Its thread is stuck for good, so it isn't asked for again.
    assert!(project_of(&feat).is_err());
    assert!(project_of(&fx.well).is_ok());
    fx.add(&fx.well);
    assert_eq!(fx.target(&fx.well), Ok(fx.well.clone()));
    assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());

    // The drive is back: the reads end, and the next finds the worktree. The
    // file is there before any read ends, so none opens the pipe after that.
    // The pipe keeps another name, to end those that opened it before.
    let pipe = fx.bin.join("pipe");
    fs::hard_link(&link, &pipe).unwrap();
    let file = fx.bin.join("file");
    fs::write(&file, &text).unwrap();
    fs::rename(&file, &link).unwrap();
    wait_until("the worktree to be found again", || {
        // Without a reader left, opening it fails instead of waiting.
        let mut nonblocking = fs::OpenOptions::new();
        nonblocking.write(true).custom_flags(libc::O_NONBLOCK);
        if let Ok(mut pipe) = nonblocking.open(&pipe) {
            // The reader may be gone by now.
            let _ = pipe.write_all(&text);
        }
        project_of(&feat).is_ok()
    });
}
