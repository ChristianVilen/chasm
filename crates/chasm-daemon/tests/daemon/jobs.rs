//! The jobs chasmd samples: an agent's runtime and the commands its tool
//! calls run, processes chasm didn't start working in a worktree, the
//! `Jobs` topic, how often it samples a watched worktree, and the ports
//! jobs listen on.

use crate::support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::View;
use chasm_client::ctl::{Request as Ctl, Response};
use chasm_model::{Harness, RunSeq, TaskKind, TaskStatus};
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

/// A project of a new repository, and an agent working in it.
fn project_and_agent(live: &Live, app: &mut App) -> (WorktreeRef, chasm_model::SessionId) {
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
    let session = match app.act(Action::NewSession {
        parent: None,
        harness: Harness::Claude,
        cwd: path.clone(),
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
        other => panic!("{other:?}\n{}", live.log()),
    };
    (WorktreeRef { project, path }, session)
}

#[test]
fn jobs_name_an_agent_s_runtime_its_commands_and_strays() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let (worktree, session) = project_and_agent(&live, &mut app);
    let repo = Path::new(&worktree.path).to_owned();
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
            no_report: false,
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
    assert!(s.daemon_footprint.is_some_and(|bytes| bytes > 0));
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
    app.client.watch_jobs(chasm_client::JobsWatch {
        worktrees: vec![worktree.clone()],
        ..Default::default()
    });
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

    // Stopped by what started it; never an agent's runtime.
    let stop = |app: &mut App, job: &Job| {
        app.act(Action::StopJob {
            pid: job.pid,
            start_us: job.start_us,
        })
    };
    assert_eq!(
        stop(&mut app, runtime),
        ActResult::Rejected {
            reason: chasm_protocol::Rejection::Unsupported {}
        }
    );
    let done = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    assert_eq!(stop(&mut app, command), done);
    assert_eq!(stop(&mut app, found), done);
    let mut stray = stray;
    assert!(
        stray.0.try_wait().unwrap().is_some(),
        "the stray still runs"
    );
    let gone = |app: &App| match &app.store.get(jobs).map(|t| &t.view) {
        Some(View::Jobs(s)) => s.jobs.iter().all(|j| {
            (j.pid, j.start_us) != (command.pid, command.start_us) && (j.pid, j.start_us) != id
        }),
        _ => false,
    };
    app.wait("the stopped jobs gone", gone);
    // Gone already is done.
    assert_eq!(stop(&mut app, found), done);
    drop(stray);

    // The agent is told on its next prompt, once.
    let send = |app: &mut App, text: &str| {
        let sent = app.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: text.into(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        });
        assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    };
    let received = || fs::read_to_string(live.fake.path().join("received-0")).unwrap_or_default();
    let told = "The user stopped a command you started, `sleep 31`.";
    send(&mut app, "done first");
    wait_until("the note reaching the agent", || {
        received().contains("done first")
    });
    let heard = received();
    assert_eq!(heard.matches(told).count(), 1, "{heard}");
    assert!(heard.find(told) < heard.find("done first"), "{heard}");
    send(&mut app, "done again");
    wait_until("the next prompt", || received().contains("done again"));
    assert_eq!(received().matches(told).count(), 1, "{}", received());
}

#[test]
fn ports_of_an_agent_s_command_and_a_stray_are_listed_and_probed() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let (worktree, session) = project_and_agent(&live, &mut app);
    // HTTPServer.server_bind resolves the host name before listening. DNS
    // latency would count against the port discovery deadline.
    let serve = r#"python3 -c 'import http.server, socketserver
socketserver.ThreadingTCPServer(("127.0.0.1", 0), http.server.SimpleHTTPRequestHandler).serve_forever()'"#;
    let stray = Stray(
        Command::new("python3")
            .args(["-c", "import socket,time\ns=socket.socket()\ns.bind(('127.0.0.1',0))\ns.listen()\ntime.sleep(61)"])
            .current_dir(&worktree.path)
            .spawn()
            .unwrap(),
    );
    let jobs = app.subscribe(Topic::Jobs {});
    app.client.watch_jobs(chasm_client::JobsWatch {
        ports: true,
        ..Default::default()
    });
    assert!(matches!(
        app.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: format!("run {serve}"),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        }),
        ActResult::Done { .. }
    ));
    let snapshot = |app: &App| match &app.store.get(jobs).map(|t| &t.view) {
        Some(View::Jobs(s)) => Some(s.clone()),
        _ => None,
    };
    let agent = JobOwner::Agent { session };
    // A page, read and probed every 3 s while ports show: well before
    // the next full sample. Timed from when the command shows, since the
    // agent's turn that starts it takes what the machine gives.
    let command = |app: &App| {
        snapshot(app).and_then(|s| {
            s.jobs
                .into_iter()
                .find(|j| j.owner == agent && j.role == JobRole::Command {})
        })
    };
    app.wait("the command", |app| command(app).is_some());
    let shown = Instant::now();
    app.wait("the command's web port", |app| {
        command(app).is_some_and(|j| j.ports.len() == 1 && j.ports[0].web == Some(true))
    });
    assert!(
        shown.elapsed() < Duration::from_secs(15),
        "the full cadence is 15 s: {:?}",
        shown.elapsed()
    );
    let web = command(&app).unwrap();
    let url = web.ports[0].named_origin().expect("verified agent server");
    let response = request(url);
    assert_eq!(
        response.split_whitespace().nth(1),
        Some("200"),
        "{response}"
    );
    let s = snapshot(&app).unwrap();
    let runtime = (s.jobs.iter())
        .find(|j| j.owner == agent && j.role == JobRole::Runtime {})
        .unwrap();
    assert!(runtime.ports.is_empty(), "{runtime:?}");

    // A stray's, found at a full sample: it answers nothing, so the
    // probe is unsure.
    let pid = stray.0.id() as i32;
    let mut found = None;
    wait_until("the stray's port", || {
        found = sampled(&live)
            .and_then(|s| s.jobs.into_iter().find(|j| j.pid == pid))
            .filter(|j| !j.ports.is_empty());
        found.is_some()
    });
    let found = found.unwrap();
    assert_eq!(found.role, JobRole::Stray {});
    assert_eq!(found.ports.len(), 1);
    assert_ne!(found.ports[0].web, Some(true));
    assert!(found.ports[0].named_url.is_none());
    drop(stray);
}

#[test]
fn a_subagent_at_work_is_listed_in_its_sessions_row_until_it_ends() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let (_, session) = project_and_agent(&live, &mut app);
    let index = app.subscribe(Topic::Index {});
    let sent = app.act(Action::Send {
        attachments: Vec::new(),
        session,
        text: "subagent 2".into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    app.wait("the subagent in its session's row", |app| {
        app.summary(index, session).is_some_and(|row| {
            // A subagent is no background command.
            row.background.is_none()
                && matches!(
                    &row.subagents[..],
                    [sub] if sub.title == "Survey the callers"
                        && sub.phase() == chasm_model::SubagentPhase::Working
                        && sub.started_ms.is_some()
                )
        })
    });
    app.wait("the row without it once it ended", |app| {
        app.summary(index, session).is_some_and(|row| {
            row.subagents.is_empty() && row.status == (chasm_protocol::SessionStatus::Idle {})
        })
    });
    // In the foreground it reported in its call's result, so it has no
    // report item.
    let items = live.timeline(&session.to_string());
    let bodies: Vec<_> = items.iter().map(|(_, item)| &item.body).collect();
    assert!(
        bodies.iter().any(|body| matches!(
            body,
            chasm_model::ItemBody::Subagent { result: Some(r), ended_ms: Some(_), agent, .. }
                if r.preview.contains("Three callers") && agent.report.is_none()
        )),
        "{bodies:#?}"
    );
    assert!(
        !(bodies.iter()).any(|body| matches!(body, chasm_model::ItemBody::SubagentReport { .. })),
        "{bodies:#?}"
    );
}

#[test]
fn a_claude_background_task_is_stopped_by_claude_and_not_noted() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let (_, session) = project_and_agent(&live, &mut app);
    let send = |app: &mut App, text: &str| {
        let sent = app.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: text.into(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        });
        assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    };
    send(&mut app, "background sleep 37");
    let mut job = None;
    wait_until("the agent's background command", || {
        job = sampled(&live).and_then(|s| find(&s, JobRole::Command {}, "sleep 37").cloned());
        job.is_some()
    });
    let job = job.unwrap();
    // The command may run before Claude reports its task; stopped before
    // chasmd heard of the task, it would be signalled and noted.
    let handle = app.subscribe(Topic::Live { session });
    app.wait("Claude's background task", |app| {
        app.live(handle).is_some_and(|l| {
            l.state.tasks.iter().any(|t| {
                t.kind == TaskKind::Bash && t.backgrounded && t.status == TaskStatus::Running
            })
        })
    });
    assert_eq!(
        app.act(Action::StopJob {
            pid: job.pid,
            start_us: job.start_us
        }),
        ActResult::Done {
            created: None,
            draft_rev: None
        }
    );
    assert!(!support::alive(job.pid), "the command still runs");
    // Claude said so in its task list; the agent isn't told again.
    let received = || fs::read_to_string(live.fake.path().join("received-0")).unwrap_or_default();
    send(&mut app, "done next");
    wait_until("the next prompt", || received().contains("done next"));
    assert!(!received().contains("chasm-note"), "{}", received());
}

fn request(origin: &str) -> String {
    request_path(origin, "/")
}

fn request_path(origin: &str, path: &str) -> String {
    use std::io::{Read, Write};
    let authority = origin.strip_prefix("http://").unwrap();
    let port = authority
        .rsplit_once(':')
        .unwrap()
        .1
        .parse::<u16>()
        .unwrap();
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn named_servers_follow_live_worktrees_without_jobs_subscribers() {
    let live = Live::new(&[]);
    let mut app = App::new(&live);
    let mut dirs = Vec::new();
    for name in ["first", "second"] {
        let dir = live.env.home.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("index.html"), name).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        assert!(matches!(
            app.act(Action::OpenProject {
                path: dir.to_str().unwrap().into()
            }),
            ActResult::Done { .. }
        ));
        dirs.push(dir);
    }
    let serve = |dir: &Path, bind: &str, port: u16| {
        Stray(
            Command::new("python3")
                .args([
                    "-c",
                    r#"
import http.server,os,socketserver,sys,time
class Page(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path!="/hold":
            return super().do_GET()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"started")
        open("started","w").close()
        while not os.path.exists("finish"):
            time.sleep(0.01)
        self.wfile.write(b"finished")
class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address=True
    allow_reuse_port=True
s=Server((sys.argv[1],int(sys.argv[3])),Page)
if sys.argv[3]!="0":
    open("shadow","w").close()
s.timeout=0.05
while True:
    if os.path.exists("move") and sys.argv[1]=="0.0.0.0":
        os.chdir(sys.argv[2])
        open("moved","w").close()
    s.handle_request()
"#,
                    bind,
                ])
                .arg(&dirs[1])
                .arg(port.to_string())
                .current_dir(dir)
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    let first = serve(&dirs[0], "0.0.0.0", 0);
    let other = serve(&dirs[0], "127.0.0.1", 0);
    let origin = |daemon: &Live, server: &Stray| {
        sampled(daemon)?
            .jobs
            .into_iter()
            .find(|j| j.pid == server.0.id() as i32)?
            .ports
            .first()?
            .named_origin()
            .map(str::to_owned)
    };
    let discover = |daemon: &Live, server: &Stray| {
        let mut url = None;
        wait_until("a named origin", || {
            url = origin(daemon, server);
            url.is_some()
        });
        url.unwrap()
    };
    let old = discover(&live, &first);
    let sibling = discover(&live, &other);
    assert_ne!(old, sibling);
    assert!(request(&old).ends_with("first"));
    let response = request(&sibling);
    assert!(response.ends_with("first"), "{response}");
    let second = Live::new(&[]);
    let mut second_app = App::new(&second);
    assert!(matches!(
        second_app.act(Action::OpenProject {
            path: dirs[0].to_str().unwrap().into()
        }),
        ActResult::Done { .. }
    ));
    let parallel = discover(&second, &other);
    assert_ne!(
        parallel.rsplit_once(':').unwrap().1,
        sibling.rsplit_once(':').unwrap().1
    );
    assert!(request(&parallel).ends_with("first"));
    let port = parallel.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
    second.ctl(Ctl::Shutdown);
    wait_until("router shutdown", || {
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
    });

    let backend = sampled(&live)
        .unwrap()
        .jobs
        .into_iter()
        .find(|job| job.pid == first.0.id() as i32)
        .unwrap()
        .ports[0]
        .port;
    let held = old.clone();
    let pending = std::thread::spawn(move || request_path(&held, "/hold"));
    wait_until("established response", || dirs[0].join("started").exists());
    let shadow = serve(&dirs[1], "127.0.0.1", backend);
    wait_until("wildcard shadow", || dirs[1].join("shadow").exists());
    let refused = request(&old);
    assert!(!refused.contains("second"), "{refused}");
    assert!(origin(&live, &first).is_none());
    assert!(request(&old).starts_with("HTTP/1.1 404"));
    fs::write(dirs[0].join("finish"), "").unwrap();
    assert!(pending.join().unwrap().ends_with("startedfinished"));
    drop(shadow);
    assert_eq!(discover(&live, &first), old);
    fs::write(dirs[0].join("move"), "").unwrap();
    wait_until("server changed directories", || {
        dirs[1].join("moved").exists()
    });
    assert!(!request(&old).contains("second"));
    let new = discover(&live, &first);
    assert_ne!(old, new);
    assert!(request(&new).ends_with("second"));
    assert!(request(&old).starts_with("HTTP/1.1 404"));
    drop(first);
    sampled(&live).unwrap();
    assert!(request(&new).starts_with("HTTP/1.1 404"));
    let response = request(&sibling);
    assert!(response.ends_with("first"), "{response}");
}
