//! The jobs chasmd samples: an agent's runtime and the commands its tool
//! calls run, processes chasm didn't start working in a worktree, the
//! `Jobs` topic and how often it samples a watched worktree.

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::View;
use chasm_daemon::ctl::{Request as Ctl, Response};
use chasm_model::{Harness, RunSeq};
use chasm_protocol::{
    ActResult, Action, Created, Job, JobOwner, JobRole, JobsSnapshot, SendMode, Topic, WorktreeRef,
};
use support::app::App;
use support::live::Live;
use support::wait_until;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn sampled(live: &Live) -> Option<JobsSnapshot> {
    match live.ctl(Ctl::Jobs { fresh: true }) {
        Response::Jobs(s) => s.map(|s| *s),
        other => panic!("{other:?}"),
    }
}

fn find<'a>(s: &'a JobsSnapshot, role: JobRole, command: &str) -> Option<&'a Job> {
    s.jobs
        .iter()
        .find(|j| j.role == role && j.command == command)
}

/// Kills the stray this test started, however it ends.
struct Stray(std::process::Child);

impl Drop for Stray {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn jobs_name_an_agent_s_runtime_its_commands_and_strays() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let repo = live.env.home.path().join("code").join("web");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let repo = fs::canonicalize(&repo).unwrap();
    let path = repo.to_str().unwrap().to_owned();
    let project = match app.act(Action::OpenProject { path: path.clone() }) {
        ActResult::Done {
            created: Some(Created::Project { project, .. }),
            ..
        } => project,
        other => panic!("{other:?}"),
    };
    let worktree = WorktreeRef {
        project,
        path: path.clone(),
    };
    let session = match app.act(Action::NewSession {
        harness: Harness::Claude,
        cwd: path.clone(),
        project: None,
        resume: None,
        fork: false,
        ask_approvals: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    };
    let stray = Stray(
        Command::new("sleep")
            .arg("61")
            .current_dir(&repo)
            .spawn()
            .unwrap(),
    );
    assert!(matches!(
        app.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: "run sleep 31".into(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
        }),
        ActResult::Done { .. }
    ));

    let mut snapshot = None;
    wait_until("the agent's command and the stray", || {
        snapshot = sampled(&live);
        snapshot.as_ref().is_some_and(|s| {
            find(s, JobRole::Command {}, "sleep 31").is_some()
                && find(s, JobRole::Stray {}, "sleep 61").is_some()
        })
    });
    let s = snapshot.unwrap();
    let agent = JobOwner::Agent { session };
    let runtime = s
        .jobs
        .iter()
        .find(|j| j.role == JobRole::Runtime {} && j.owner == agent)
        .expect("the agent's runtime");
    assert_eq!(runtime.worktree.as_ref(), Some(&worktree));
    assert!(runtime.footprint > 0, "{runtime:?}");
    // The new session's first run: what a stop of it names.
    assert_eq!(runtime.run, Some(RunSeq(1)));
    let command = find(&s, JobRole::Command {}, "sleep 31").unwrap();
    assert_eq!(command.owner, agent);
    assert_eq!(command.run, Some(RunSeq(1)));
    assert_eq!(command.worktree.as_ref(), Some(&worktree));
    assert!(
        !command.procs.iter().any(|p| p.pid == runtime.pid),
        "{command:?}"
    );
    let found = find(&s, JobRole::Stray {}, "sleep 61").unwrap();
    assert_eq!(found.owner, JobOwner::Stray {});
    assert_eq!(found.pid, stray.0.id() as i32);
    assert_eq!(found.worktree.as_ref(), Some(&worktree));
    assert!(s.host.cpus > 0 && s.host.memory > 0);

    // The topic, every 2 s while the worktree is watched.
    let jobs = app.subscribe(Topic::Jobs {});
    let at = |app: &App| match &app.store.get(jobs).map(|t| &t.view) {
        Some(View::Jobs(s)) => Some(s.sampled_at_ms),
        _ => None,
    };
    app.wait("the jobs snapshot", |app| at(app).is_some());
    let first = at(&app).unwrap();
    let watched = Instant::now();
    app.client.watch_jobs(vec![worktree.clone()], false);
    app.wait("two more samples", |app| {
        at(app).is_some_and(|t| t >= first + 2 * 1500)
    });
    assert!(
        watched.elapsed() < Duration::from_secs(10),
        "the full cadence is 15 s: {:?}",
        watched.elapsed()
    );

    // A dismissed job says so.
    let id = (found.pid, found.start_us);
    assert_eq!(
        app.act(Action::DismissRunaway {
            pid: id.0,
            start_us: id.1
        }),
        ActResult::Done {
            created: None,
            draft_rev: None
        }
    );
    let dismissed = |app: &App| match &app.store.get(jobs).map(|t| &t.view) {
        Some(View::Jobs(s)) => s
            .jobs
            .iter()
            .any(|j| (j.pid, j.start_us) == id && j.dismissed),
        _ => false,
    };
    app.wait("the job dismissed", dismissed);
    drop(stray);
}
