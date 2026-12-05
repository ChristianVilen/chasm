//! Terminals end to end: a real chasmd starting shells on PTY shims in a
//! disposable git repository's linked worktree.

mod support;

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use chasm_daemon::ctl::{Request as Ctl, Response, RunState, RunStatus};
use chasm_daemon::terminal::SHELL_BIN_ENV;
use chasm_model::{ActionId, TerminalId};
use chasm_protocol::{
    ActResult, Action, ClientKind, ClientMsg, Created, ProjectId, Rejection, WorktreeRef, wire,
};
use chasm_run::session_dir::{self, ABANDONED, INTENT, Intent};
use chasm_shim_protocol::{
    Event, Features, InputEvent, PROTOCOL, Request, Role, Screen, ShimKind, read_msg, write_msg,
};
use support::app::App;
use support::live::Live;
use support::{TIMEOUT, alive, wait_until};

struct Fixture {
    live: Live,
    project: ProjectId,
    /// The linked worktree, canonical.
    worktree: PathBuf,
    _repo: tempfile::TempDir,
}

impl Fixture {
    /// A chasmd whose terminals run `/bin/sh`, so what they print is
    /// predictable, with a project of one linked worktree.
    fn new() -> Self {
        Self::with_shell("/bin/sh")
    }

    fn with_shell(shell: &'static str) -> Self {
        let repo = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(repo.path()).unwrap().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(
            &root,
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
        );
        let worktree = root.with_file_name("wt");
        git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "wt",
                worktree.to_str().unwrap(),
            ],
        );
        let live = Live::with_vars(&[], &[(SHELL_BIN_ENV, shell)]);
        let project = match live.ctl(Ctl::ProjectAdd { path: root }) {
            Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
            other => panic!("{other:?}"),
        };
        Self {
            live,
            project,
            worktree,
            _repo: repo,
        }
    }

    fn worktree_ref(&self) -> WorktreeRef {
        WorktreeRef {
            project: self.project.clone(),
            path: self.worktree.to_str().unwrap().into(),
        }
    }

    fn app(&self) -> App {
        App::with_kind(&self.live, ClientKind::Ctl)
    }

    fn run(&self, terminal: TerminalId, run: &str) -> Option<RunStatus> {
        let status = self.live.env.status()?;
        let terminal = terminal.to_string();
        status
            .runs
            .into_iter()
            .find(|r| r.session_id == terminal && r.run_id == run)
    }

    /// Waits for the run to leave `Starting`, and returns its status.
    fn settled(&self, terminal: TerminalId, run: &str) -> RunStatus {
        let mut settled = None;
        wait_until("the terminal's run to start or fail", || {
            settled = self
                .run(terminal, run)
                .filter(|r| r.state != RunState::Starting);
            settled.is_some()
        });
        settled.unwrap()
    }

    fn child_pid(&self, terminal: TerminalId, run: &str) -> i32 {
        match self.settled(terminal, run) {
            RunStatus {
                state: RunState::Attached { child_pid },
                kind: Some(ShimKind::Pty),
                ..
            } => child_pid,
            other => panic!("{other:?}\n{}", self.live.log()),
        }
    }

    fn viewer(&self, terminal: TerminalId, run: &str) -> Viewer {
        let socket = self
            .live
            .env
            .paths
            .shim_socket_path(&terminal.to_string(), run)
            .unwrap();
        Viewer::connect(
            &socket,
            self.live.env.paths.channel.as_str(),
            &terminal.to_string(),
            run,
        )
    }

    /// The terminals with a directory.
    fn terminal_dirs(&self) -> BTreeSet<String> {
        let db = self.live.env.db();
        let mut stmt = db.prepare("SELECT terminal_id FROM terminals").unwrap();
        let known: BTreeSet<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        fs::read_dir(self.live.env.paths.data_dir.join("sessions"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| known.contains(name))
            .collect()
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn terminal(result: &ActResult) -> TerminalId {
    match result {
        ActResult::Done {
            created: Some(Created::Terminal { terminal }),
            ..
        } => *terminal,
        other => panic!("{other:?}"),
    }
}

/// A viewer connection to a terminal's shim, as the UI makes, applying
/// frames as they arrive.
struct Viewer {
    stream: UnixStream,
    view: Arc<(Mutex<View>, Condvar)>,
}

#[derive(Default)]
struct View {
    screen: Option<Screen>,
    /// Why the connection ended.
    ended: Option<String>,
}

impl Viewer {
    fn connect(socket: &Path, channel: &str, session: &str, run: &str) -> Self {
        let mut stream = UnixStream::connect(socket).unwrap();
        let hello = Request::Hello {
            protocol: PROTOCOL,
            channel: channel.into(),
            epoch: 0,
            role: Role::Viewer,
            frames: true,
            features: Features::EMPTY,
            session_id: Some(session.into()),
            run_id: Some(run.into()),
        };
        write_msg(&mut stream, &hello).unwrap();
        let view = Arc::new((Mutex::new(View::default()), Condvar::new()));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        std::thread::spawn({
            let view = view.clone();
            move || {
                let why = loop {
                    match read_msg::<Event>(&mut reader) {
                        Ok(Some(Event::Frame(frame))) => {
                            let mut v = view.0.lock().unwrap();
                            match &mut v.screen {
                                Some(screen) => {
                                    if screen.apply(&frame).is_err() {
                                        break "a frame didn't follow the last one".into();
                                    }
                                }
                                None => v.screen = Screen::from_full(&frame),
                            }
                            view.1.notify_all();
                        }
                        Ok(Some(Event::HelloAck { kind, .. })) if kind != ShimKind::Pty => {
                            break format!("not a PTY shim: {kind:?}");
                        }
                        Ok(Some(Event::Refused { reason, detail, .. })) => {
                            break format!("refused: {reason:?} {detail}");
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break "closed".to_owned(),
                        Err(e) => break e.to_string(),
                    }
                };
                view.0.lock().unwrap().ended = Some(why);
                view.1.notify_all();
            }
        });
        Self { stream, view }
    }

    /// Types `line` and Return.
    fn type_line(&mut self, line: &str) {
        let paste = Request::Input(InputEvent::Paste(format!("{line}\r")));
        write_msg(&mut self.stream, &paste).unwrap();
    }

    /// Waits for a screen row starting with `prefix` and returns the rest.
    fn wait_row(&self, prefix: &str) -> String {
        let deadline = Instant::now() + TIMEOUT;
        let mut v = self.view.0.lock().unwrap();
        loop {
            let row = v.screen.as_ref().and_then(|screen| {
                screen
                    .text()
                    .into_iter()
                    .find_map(|row| row.strip_prefix(prefix).map(|r| r.trim_end().to_owned()))
            });
            if let Some(row) = row {
                return row;
            }
            if let Some(why) = &v.ended {
                panic!("viewer ended before {prefix:?}: {why}");
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for {prefix:?}: {:#?}",
                v.screen.as_ref().map(Screen::text)
            );
            v = self.view.1.wait_timeout(v, left).unwrap().0;
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

#[test]
fn a_shell_runs_in_its_worktree_and_outlives_chasmd() {
    let mut fx = Fixture::new();
    let mut app = fx.app();
    let id = chasm_client::new_action_id();
    let action = Action::CreateShell {
        worktree: fx.worktree_ref(),
    };
    let created = app.act_as(id, action.clone());
    let shell = terminal(&created);
    let pid = fx.child_pid(shell, "1");

    let mut viewer = fx.viewer(shell, "1");
    // Printed on lines of their own, so the echoed command isn't matched.
    viewer.type_line(r#"printf 'P=%s\nD=%s\nT=%s\n' "$(pwd -P)" "$$" "$TERM""#);
    assert_eq!(viewer.wait_row("P="), fx.worktree.to_str().unwrap());
    assert_eq!(viewer.wait_row("D="), pid.to_string());
    assert_eq!(viewer.wait_row("T="), "xterm-256color");
    let intent: Intent = session_dir::read_json(&fx.live.dir(&shell.to_string(), "1"), INTENT)
        .unwrap()
        .unwrap();
    assert_eq!(intent.argv, ["/bin/sh", "-l"]);
    assert_eq!(intent.env["SHELL"], "/bin/sh");

    // The shell and the viewer's connection outlive chasmd; the next one
    // attaches to the same child.
    let epoch = fx.live.env.status().unwrap().epoch;
    fx.live.kill9();
    fx.live.start();
    assert!(fx.live.env.status().unwrap().epoch > epoch);
    assert_eq!(fx.child_pid(shell, "1"), pid);
    viewer.type_line(r#"printf 'A=%s\n' "$$""#);
    assert_eq!(viewer.wait_row("A="), pid.to_string());

    // The same action after the restart is the same terminal, still with
    // one child.
    let mut app = fx.app();
    assert_eq!(app.act_as(id, action), created);
    assert_eq!(fx.terminal_dirs(), BTreeSet::from([shell.to_string()]));
    assert_eq!(fx.child_pid(shell, "1"), pid);
    // Under another ID it is another terminal.
    let other = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    assert_ne!(other, shell);
    assert_ne!(fx.child_pid(other, "1"), pid);

    // Closing hangs up the shell, and kills one that ignores that; closing
    // again changes nothing.
    viewer.type_line(r#"trap '' HUP; printf 'H=%s\n' ignored"#);
    assert_eq!(viewer.wait_row("H="), "ignored");
    let close = Action::CloseTerminal { terminal: shell };
    let done = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    assert_eq!(app.act(close.clone()), done);
    wait_until("the shell to exit", || !alive(pid));
    wait_until("its run to end", || {
        matches!(
            fx.run(shell, "1"),
            Some(RunStatus {
                state: RunState::Exited {
                    signal: Some(libc::SIGKILL),
                    ..
                },
                kind: Some(ShimKind::Pty),
                ..
            })
        )
    });
    assert_eq!(app.act(close), done);
    assert!(
        fx.run(other, "1")
            .is_some_and(|r| matches!(r.state, RunState::Attached { .. }))
    );
    // An unknown terminal is no terminal.
    assert_eq!(
        app.act(Action::CloseTerminal {
            terminal: TerminalId(ulid::Ulid::generate())
        }),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
    // A terminal is no agent session.
    match fx.live.ctl(Ctl::Live {
        session_id: shell.to_string(),
    }) {
        Response::Error(_) => {}
        other => panic!("{other:?}"),
    }
}

/// Sends an action on a connection of its own and closes it without
/// reading the reply.
fn act_and_hang_up(fx: &Fixture, action_id: ActionId, action: Action) {
    let paths = &fx.live.env.paths;
    let mut stream = UnixStream::connect(paths.socket_path("chasmd.sock").unwrap()).unwrap();
    let config = chasm_client::Config {
        channel: paths.channel.to_string(),
        kind: ClientKind::Ctl,
        build_id: chasm_build::BUILD_ID.to_owned(),
        build_seq: chasm_build::BUILD_SEQ,
    };
    wire::write(&mut stream, &config.hello()).unwrap();
    wire::write(&mut stream, &ClientMsg::Act { action_id, action }).unwrap();
    stream.flush().unwrap();
    let receipt = || {
        fx.live
            .env
            .db()
            .query_row(
                "SELECT 1 FROM receipts WHERE action_id = ?1",
                [action_id.to_string()],
                |_| Ok(()),
            )
            .is_ok()
    };
    wait_until("the action's receipt", receipt);
}

#[test]
fn replays_and_popup_races_converge() {
    let mut fx = Fixture::new();
    let popup = Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    };

    // A reply lost with its connection: the retry gets the same terminal,
    // before and after a restart.
    let lost = chasm_client::new_action_id();
    act_and_hang_up(&fx, lost, popup.clone());
    let first = terminal(&fx.app().act_as(lost, popup.clone()));
    let pid = fx.child_pid(first, "1");
    fx.live.kill9();
    fx.live.start();
    assert_eq!(terminal(&fx.app().act_as(lost, popup.clone())), first);
    assert_eq!(fx.child_pid(first, "1"), pid);
    // Its ID with another payload is refused.
    assert_eq!(
        fx.app().act_as(
            lost,
            Action::CreateShell {
                worktree: fx.worktree_ref()
            }
        ),
        ActResult::Rejected {
            reason: Rejection::PayloadMismatch {}
        }
    );

    // Popups asked for at once on many connections are the one popup.
    let race = |fx: &Fixture| -> BTreeSet<TerminalId> {
        let apps: Vec<App> = (0..4).map(|_| fx.app()).collect();
        let ids: Vec<ActionId> = (0..4).map(|_| chasm_client::new_action_id()).collect();
        for (app, id) in apps.iter().zip(&ids) {
            app.client.act_with_id(*id, popup.clone());
        }
        apps.into_iter()
            .zip(ids)
            .map(|(mut app, id)| terminal(&app.ack(id)))
            .collect()
    };
    assert_eq!(race(&fx), BTreeSet::from([first]));
    assert_eq!(fx.terminal_dirs(), BTreeSet::from([first.to_string()]));

    // Once its shell has exited, the popup's next run starts, once.
    let mut viewer = fx.viewer(first, "1");
    viewer.type_line("exit");
    wait_until(
        "the popup's run to end",
        || matches!(fx.run(first, "1"), Some(r) if matches!(r.state, RunState::Exited { .. })),
    );
    assert_eq!(race(&fx), BTreeSet::from([first]));
    let second = fx.child_pid(first, "2");
    assert_ne!(second, pid);
    assert!(fx.run(first, "3").is_none());

    // A closed popup is replaced by a new terminal.
    let mut app = fx.app();
    app.act(Action::CloseTerminal { terminal: first });
    wait_until("the closed popup to exit", || !alive(second));
    let next = terminal(&app.act(popup.clone()));
    assert_ne!(next, first);
    fx.child_pid(next, "1");
}

#[test]
fn failed_starts_are_visible_and_survive_restarts() {
    let mut fx = Fixture::with_shell("/nonexistent/shell");
    let mut app = fx.app();

    // No shell.
    let no_shell = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    let status = fx.settled(no_shell, "1");
    assert_eq!(status.state, RunState::SpawnFailed, "{status:?}");
    assert!(
        status
            .detail
            .contains("/nonexistent/shell is not an executable"),
        "{status:?}"
    );

    let popup = Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    };
    let failed_popup = terminal(&app.act(popup.clone()));
    assert_eq!(fx.settled(failed_popup, "1").state, RunState::SpawnFailed);

    // With a shell, the popup's next run starts; with its first run never
    // having had a directory, it is still no agent session.
    fx.live.vars = vec![(SHELL_BIN_ENV, "/bin/sh")];
    fx.live.kill9();
    fx.live.start();
    let mut app = fx.app();
    assert_eq!(terminal(&app.act(popup)), failed_popup);
    fx.child_pid(failed_popup, "2");
    match fx.live.ctl(Ctl::Live {
        session_id: failed_popup.to_string(),
    }) {
        Response::Error(_) => {}
        other => panic!("{other:?}"),
    }

    // No worktree directory: git still lists it.
    fs::remove_dir_all(&fx.worktree).unwrap();
    let no_dir = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    let status = fx.settled(no_dir, "1");
    assert_eq!(status.state, RunState::SpawnFailed, "{status:?}");
    assert!(status.detail.contains("is not a directory"), "{status:?}");
    // A worktree git doesn't list is none.
    assert_eq!(
        app.act(Action::CreateShell {
            worktree: WorktreeRef {
                project: fx.project.clone(),
                path: "/tmp".into(),
            }
        }),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );

    // chasmd stopped after reserving runs: one before writing its intent,
    // one before spawning its shim.
    fx.live.kill9();
    let reserve = |id: TerminalId| {
        fx.live
            .env
            .db()
            .execute(
                "INSERT INTO terminals (terminal_id, project_id, worktree, kind, current_run, \
                 created_at) VALUES (?1, ?2, ?3, 'shell', '1', 0)",
                [id.to_string(), fx.project.0.clone(), "/tmp".into()],
            )
            .unwrap();
    };
    let unwritten = TerminalId(ulid::Ulid::generate());
    reserve(unwritten);
    let unspawned = TerminalId(ulid::Ulid::generate());
    reserve(unspawned);
    let dir = fx.live.env.run_dir(&unspawned.to_string(), "1");
    let intent = Intent {
        session_id: unspawned.to_string(),
        run_id: "1".into(),
        kind: ShimKind::Pty,
        run_token: session_dir::new_run_token().unwrap(),
        channel: fx.live.env.paths.channel.to_string(),
        argv: vec!["/bin/sh".into(), "-l".into()],
        cwd: Some("/tmp".into()),
        env: Default::default(),
        size: Some((80, 24)),
    };
    session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
    fx.live.start();
    for _ in 0..2 {
        for (id, detail) in [
            (no_shell, "/nonexistent/shell is not an executable"),
            (no_dir, "is not a directory"),
            (unwritten, "chasmd stopped before starting the shell"),
            (unspawned, "the shim never started the child"),
        ] {
            let status = fx.settled(id, "1");
            assert_eq!(status.state, RunState::SpawnFailed, "{status:?}");
            assert_eq!(status.kind, Some(ShimKind::Pty), "{status:?}");
            assert!(status.detail.contains(detail), "{status:?}");
        }
        // No shim may start it later.
        assert!(dir.join(ABANDONED).exists());
        fx.live.kill9();
        fx.live.start();
    }
}
