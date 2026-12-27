//! Terminals end to end: a real chasmd starting shells on PTY shims in a
//! disposable git repository's linked worktree.

use crate::support;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::ctl::{Request as Ctl, Response, RunState, RunStatus};
use chasm_client::{TopicHandle, View as TopicView};
use chasm_daemon::terminal::{QUICK_EXIT, ReopenCwd, reopen_cwd};
use chasm_model::{ActionId, RunSeq, TerminalId};
use chasm_protocol::{
    ActResult, Action, ClientKind, ClientMsg, CommandEnd, Created, FetchBody, FetchReq, Key,
    ProjectId, Rejection, Row, TerminalKind, TerminalLifecycle, TerminalRow, Topic, WorktreeRef,
    wire,
};
use chasm_run::session_dir::{self, ABANDONED, CHILD, ChildInfo, EXIT, ExitInfo, INTENT, Intent};
use chasm_shim_protocol::{InputEvent, Request, ShimKind};
use support::app::App;
use support::live::Live;
use support::viewer::Viewer;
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
        Self::with_shell(Path::new("/bin/sh"))
    }

    /// One whose terminals keep their panes once their shells exit, as
    /// `terminal.remain_on_exit` says.
    fn remaining() -> Self {
        Self::with_config(&format!(
            "{}  remain_on_exit: true\n",
            shell_config(Path::new("/bin/sh"))
        ))
    }

    fn with_shell(shell: &Path) -> Self {
        Self::with_config(&shell_config(shell))
    }

    fn with_config(config: &str) -> Self {
        Self::with_chasmd_vars(config, &[])
    }

    /// One whose chasmd also has `vars` in its environment.
    fn with_chasmd_vars(config: &str, vars: &[(&'static str, &'static str)]) -> Self {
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
        let vars = [vars, &[("CHASM_TEST_CLOSE_GRACE_MS", "500")]].concat();
        let live = Live::with_config(&[], &vars, config);
        // Read by a login shell after the system's profile, which can set
        // a prompt that retitles the window, as Arch's does: a test's shell
        // prints only what the test types.
        fs::write(
            live.env.home.path().join(".profile"),
            "unset PROMPT_COMMAND\nPS1='$ '\n",
        )
        .unwrap();
        let project = match live.ctl(Ctl::ProjectAdd {
            path: root,
            name: None,
        }) {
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
#[test]
fn stopping_a_shell_s_foreground_job_interrupts_it_first() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let shell = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    let shell_pid = fx.child_pid(shell, "1");
    let mut viewer = fx.viewer(shell, "1");
    viewer.type_line(r#"sh -c 'trap "echo GOT=INT; exit 0" INT; sleep 67 & wait'"#);
    let owner = chasm_protocol::JobOwner::Terminal { terminal: shell };
    let mut job = None;
    wait_until("the shell's foreground job", || {
        let Response::Jobs(Some(s)) = fx.live.ctl(Ctl::Jobs { fresh: true }) else {
            return false;
        };
        job = (s.jobs.into_iter())
            .find(|j| j.owner == owner && j.role == chasm_protocol::JobRole::Foreground {});
        job.as_ref().is_some_and(|j| j.procs.len() == 2)
    });
    let job = job.unwrap();
    let stop = |app: &mut App, pid, start_us| app.act(Action::StopJob { pid, start_us });
    assert!(matches!(
        stop(&mut app, job.pid, job.start_us),
        ActResult::Done { .. }
    ));
    // SIGINT reached its group, which a SIGTERM wouldn't have shown.
    assert_eq!(viewer.wait_row("GOT="), "INT");
    assert!(alive(shell_pid), "the shell itself was signalled");
    // The sleep a non-interactive sh starts in the background ignores
    // SIGINT and outlives it: what is left is terminated.
    let sleep = (job.procs.iter())
        .find(|p| p.pid != job.pid)
        .expect("the sleep")
        .pid;
    assert!(!alive(sleep), "the sleep outlived the stop");
    // The shell is never stopped.
    let Response::Jobs(Some(s)) = fx.live.ctl(Ctl::Jobs { fresh: true }) else {
        panic!("no jobs");
    };
    let sh = (s.jobs.iter())
        .find(|j| j.owner == owner && j.role == chasm_protocol::JobRole::Shell {})
        .expect("the shell's job");
    assert_eq!(
        stop(&mut app, sh.pid, sh.start_us),
        ActResult::Rejected {
            reason: Rejection::Unsupported {}
        }
    );
    app.act(Action::CloseTerminal { terminal: shell });
}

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
    // Its exited popup remains, so the next is its next run.
    let mut fx = Fixture::remaining();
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

/// The global popup is one terminal whichever worktree asks, beside the
/// worktree's own popup: an interactive shell in the home directory, in no
/// worktree, whose next run starts there too.
#[test]
fn the_global_popup_is_in_no_worktree_beside_the_worktrees_own() {
    let fx = Fixture::remaining();
    let mut app = fx.app();
    let ix = app.subscribe(Topic::Index {});
    let home = fs::canonicalize(fx.live.env.home.path()).unwrap();
    let home = home.to_str().unwrap().to_owned();
    let own = terminal(&app.act(Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    }));
    let global = Action::EnsureGlobalPopup { profile: None };
    let first = terminal(&app.act(global.clone()));
    assert_ne!(first, own);
    // Asked again, or by its profile's name, it is the same one; so is the
    // worktree's.
    assert_eq!(terminal(&app.act(global.clone())), first);
    let implicit = Action::EnsureGlobalPopup {
        profile: Some(chasm_config::IMPLICIT_PROFILE.into()),
    };
    assert_eq!(terminal(&app.act(implicit)), first);
    assert_eq!(
        terminal(&app.act(Action::EnsurePopup {
            worktree: fx.worktree_ref(),
        })),
        own
    );
    let unknown = Action::EnsureGlobalPopup {
        profile: Some("nope".into()),
    };
    assert_eq!(
        app.act(unknown),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );

    let row = wait_row(&mut app, ix, first, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    assert_eq!(row.kind, TerminalKind::GlobalPopup);
    assert_eq!(row.profile.as_deref(), Some(chasm_config::IMPLICIT_PROFILE));
    assert_eq!(
        row.worktree,
        WorktreeRef {
            project: ProjectId(String::new()),
            path: home.clone(),
        }
    );
    let own_row = terminal_row(&app, ix, own).unwrap();
    assert_eq!((own_row.kind, own_row.profile), (TerminalKind::Popup, None));

    // It starts in the home directory with no worktree or session of its
    // own in its environment.
    let intent = |run: &str| -> Intent {
        let dir = chasm_run::run_dir(&fx.live.env.paths, &first.to_string(), run);
        serde_json::from_slice(&fs::read(dir.join(INTENT)).unwrap()).unwrap()
    };
    let started = intent("1");
    assert_eq!(started.cwd.as_deref(), Some(Path::new(&home)));
    for key in ["CHASM_WORKTREE", "CHASM_SESSION"] {
        assert!(!started.env.contains_key(key), "{key} in {:?}", started.env);
    }
    assert!(started.direnv_keys.is_empty());

    // Once its shell has exited, its next run starts in the home directory.
    // Keep the viewer open until the run exits so the shim finishes reading
    // the buffered input frames under load.
    let pid = fx.child_pid(first, "1");
    let mut viewer = fx.viewer(first, "1");
    viewer.type_line("cd /tmp; exit");
    wait_until(
        "the global popup's run to end",
        || matches!(fx.run(first, "1"), Some(r) if matches!(r.state, RunState::Exited { .. })),
    );
    assert_eq!(terminal(&app.act(global)), first);
    assert_ne!(fx.child_pid(first, "2"), pid);
    assert_eq!(intent("2").cwd.as_deref(), Some(Path::new(&home)));
    assert!(alive(fx.child_pid(own, "1")));
}

/// Each profile has its own global popup, run with its accounts; with no
/// profile named, it is the active profile's.
#[test]
fn each_profile_has_its_own_global_popup() {
    let base = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    for id in ["work", "personal"] {
        fs::create_dir_all(base.join(format!(".claude-{id}"))).unwrap();
    }
    let config = format!(
        "terminal:\n  shell: /bin/sh\nprofiles:\n  \
         work:\n    claude_dir: '{b}/.claude-work'\n  \
         personal:\n    default: true\n    claude_dir: '{b}/.claude-personal'\n",
        b = base.display()
    );
    let fx = Fixture::with_config(&config);
    let mut app = fx.app();
    let ix = app.subscribe(Topic::Index {});
    let of = |profile: Option<&str>| Action::EnsureGlobalPopup {
        profile: profile.map(str::to_owned),
    };
    let personal = terminal(&app.act(of(Some("personal"))));
    let work = terminal(&app.act(of(Some("work"))));
    assert_ne!(personal, work);
    assert_eq!(terminal(&app.act(of(None))), personal);
    app.act(Action::SetActiveProfile {
        profile: "work".into(),
    });
    assert_eq!(terminal(&app.act(of(None))), work);
    for (id, profile) in [(personal, "personal"), (work, "work")] {
        fx.child_pid(id, "1");
        let row = terminal_row(&app, ix, id).unwrap();
        assert_eq!(row.profile.as_deref(), Some(profile));
        // Compared in the shell, as the path can be wider than a row.
        let claude_dir = base.join(format!(".claude-{profile}"));
        let mut viewer = fx.viewer(id, "1");
        viewer.type_line(&format!(
            "[ \"$CLAUDE_CONFIG_DIR\" = '{}' ] && echo dir=ok || echo \"dir=${{CLAUDE_CONFIG_DIR##*/}}\"",
            claude_dir.display()
        ));
        assert_eq!(viewer.wait_row("dir="), "ok", "{profile}");
    }
}

/// A config file naming `shell` as the terminals' shell.
fn shell_config(shell: &Path) -> String {
    format!("terminal:\n  shell: '{}'\n", shell.display())
}

/// A popup whose shim recorded its exit before chasmd heard of it starts
/// its next run, as a viewer that saw the exit asks; one chasmd can't
/// attach to is shown blocked, and replaced by a new popup.
#[test]
fn a_popup_follows_an_unheard_exit_and_replaces_a_blocked_one() {
    let mut fx = Fixture::new();
    let popup = Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    };
    let mut app = fx.app();
    let first = terminal(&app.act(popup.clone()));
    fx.child_pid(first, "1");
    let paths = fx.live.env.paths.clone();
    let dir = |run: &str| chasm_run::run_dir(&paths, &first.to_string(), run);
    let pgid = |run: &str| {
        session_dir::read_json::<ChildInfo>(&dir(run), CHILD)
            .unwrap()
            .unwrap()
            .pgid
    };
    let kill = |pgid: i32| {
        // SAFETY: no preconditions.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
    };

    // The shim's record of the exit, which chasmd hasn't heard.
    let first_pgid = pgid("1");
    let exit = ExitInfo {
        status: Some(3),
        signal: None,
        final_offset: 0,
        spool_broken_at: None,
        ran_ms: None,
        typed: false,
    };
    let pastes = dir("1").join(session_dir::PASTES);
    fs::create_dir(&pastes).unwrap();
    fs::write(pastes.join("image-example.png"), b"example").unwrap();
    session_dir::write_json_atomic(&dir("1"), EXIT, &exit).unwrap();
    assert_eq!(terminal(&app.act(popup.clone())), first);
    fx.child_pid(first, "2");
    assert!(!pastes.exists());
    let end: (String, Option<i32>) = fx
        .live
        .env
        .db()
        .query_row(
            "SELECT end_reason, exit_status FROM runs WHERE session_id = ?1 AND run_id = '1'",
            [first.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(end, ("exited".to_owned(), Some(3)));
    kill(first_pgid);

    // chasmd restarts and can't attach to the second run.
    let second_pgid = pgid("2");
    fx.live.kill9();
    fs::write(dir("2").join(CHILD), "{").unwrap();
    fx.live.start();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    let row = wait_row(&mut app, handle, first, "the blocked popup", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Blocked { .. })
    });
    assert_eq!(row.run, RunSeq(2));
    let next = terminal(&app.act(popup.clone()));
    assert_ne!(next, first);
    fx.child_pid(next, "1");
    app.wait("the blocked popup to leave the Index", |app| {
        terminal_row(app, handle, first).is_none()
    });
    assert_eq!(terminal(&app.act(popup)), next);
    kill(second_pgid);
}

#[test]
fn failed_starts_are_visible_and_survive_restarts() {
    // A shell the config accepts that is gone by the time it is run.
    let gone = tempfile::tempdir().unwrap();
    let shell = gone.path().join("shell");
    fs::write(&shell, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
    let mut fx = Fixture::with_shell(&shell);
    fs::remove_file(&shell).unwrap();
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
            .contains(&format!("{} is not an executable", shell.display())),
        "{status:?}"
    );

    let popup = Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    };
    let failed_popup = terminal(&app.act(popup.clone()));
    assert_eq!(fx.settled(failed_popup, "1").state, RunState::SpawnFailed);

    // With a shell, the popup's next run starts; with its first run never
    // having had a directory, it is still no agent session.
    fx.live
        .env
        .write_config(&shell_config(Path::new("/bin/sh")));
    fx.live.kill9();
    fx.live.start();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    assert_eq!(terminal(&app.act(popup)), failed_popup);
    fx.child_pid(failed_popup, "2");
    // The Index shows the popup's current run, and a failed start's reason.
    let popup_row = wait_row(
        &mut app,
        handle,
        failed_popup,
        "the popup's next run",
        |t| t.lifecycle == TerminalLifecycle::Running {},
    );
    assert_eq!(
        (popup_row.kind, popup_row.run),
        (TerminalKind::Popup, RunSeq(2))
    );
    let failed = terminal_row(&app, handle, no_shell).unwrap();
    assert!(
        matches!(&failed.lifecycle, TerminalLifecycle::Failed { message }
            if message.contains(&format!("{} is not an executable", shell.display()))),
        "{failed:?}"
    );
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
        sync_markers: Vec::new(),
        redact: Vec::new(),
        scrollback: None,
        direnv_keys: Vec::new(),
    };
    session_dir::write_json_atomic(&dir, INTENT, &intent).unwrap();
    fx.live.start();
    let not_executable = format!("{} is not an executable", shell.display());
    for _ in 0..2 {
        for (id, detail) in [
            (no_shell, not_executable.as_str()),
            // An earlier run of the popup, which has a current run.
            (failed_popup, not_executable.as_str()),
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

/// The `Index` rows of `handle`, once its snapshot is in.
fn index(app: &App, handle: TopicHandle) -> Option<HashMap<Key, Row>> {
    let topic = app.store.get(handle).filter(|t| t.is_current())?;
    match &topic.view {
        TopicView::Index(rows) => Some(rows.clone()),
        _ => None,
    }
}

fn terminal_rows(app: &App, handle: TopicHandle) -> Vec<TerminalRow> {
    index(app, handle)
        .into_iter()
        .flat_map(HashMap::into_values)
        .filter_map(|row| match row {
            Row::Terminal(t) => Some(t),
            _ => None,
        })
        .collect()
}

fn terminal_row(app: &App, handle: TopicHandle, id: TerminalId) -> Option<TerminalRow> {
    terminal_rows(app, handle).into_iter().find(|t| t.id == id)
}

/// Waits for terminal `id`'s row to satisfy `cond`, and returns it.
fn wait_row(
    app: &mut App,
    handle: TopicHandle,
    id: TerminalId,
    what: &str,
    cond: impl Fn(&TerminalRow) -> bool,
) -> TerminalRow {
    app.wait(what, |app| {
        terminal_row(app, handle, id).is_some_and(|t| cond(&t))
    });
    terminal_row(app, handle, id).unwrap()
}

/// Waits for `app`'s `Index` to equal what a fresh subscription shows.
///
/// chasmd merges updates a client has yet to be sent, so `app` may never
/// show a state that a fresh snapshot caught in passing, such as a project
/// whose worktrees are read and whose images aren't. Each time `app` hasn't
/// come to equal a snapshot in a while, it is compared with a newer one; an
/// update that `app` never gets makes it differ from them all.
fn matches_fresh(fx: &Fixture, app: &mut App, handle: TopicHandle) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let mut fresh = fx.app();
        let fresh_handle = fresh.subscribe(Topic::Index {});
        fresh.wait("a fresh Index snapshot", |f| {
            index(f, fresh_handle).is_some()
        });
        let want = index(&fresh, fresh_handle).unwrap();
        if app.holds_within(Duration::from_secs(1), |app| {
            index(app, handle).as_ref() == Some(&want)
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the Index still differs from a fresh subscription:\n{}",
            index(app, handle).map_or("it isn't current".into(), |got| differences(&got, &want))
        );
    }
}

/// The rows that differ between an `Index` and a fresh subscription's.
fn differences(got: &HashMap<Key, Row>, fresh: &HashMap<Key, Row>) -> String {
    let keys: HashSet<&Key> = got.keys().chain(fresh.keys()).collect();
    keys.into_iter()
        .filter(|key| got.get(key) != fresh.get(key))
        .map(|key| {
            format!(
                "{key:?}\n  shown: {:?}\n  fresh: {:?}\n",
                got.get(key),
                fresh.get(key)
            )
        })
        .collect()
}

#[test]
fn the_index_follows_a_shell_across_restarts() {
    let mut fx = Fixture::remaining();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, handle).is_some());
    let owner = fx.worktree_ref();

    // The row is in before the Ack.
    let shell = terminal(&app.act(Action::CreateShell {
        worktree: owner.clone(),
    }));
    let row = terminal_row(&app, handle, shell).expect("the row before the Ack");
    assert_eq!(
        (row.worktree.clone(), row.kind, row.run),
        (owner.clone(), TerminalKind::Shell, RunSeq(1))
    );
    wait_row(&mut app, handle, shell, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });

    // Title, OSC 7 directory, a bell and a command end; the terminal stays
    // in its worktree.
    let mut viewer = fx.viewer(shell, "1");
    viewer.type_line(
        r"cd /tmp; printf '\033]2;my title\007\033]7;file:///tmp\007\007\033]133;D;3\007'",
    );
    let row = wait_row(&mut app, handle, shell, "the shell's metadata", |t| {
        t.title.as_deref() == Some("my title")
            && t.cwd.as_deref() == Some("/tmp")
            && t.bell_seq == 1
            && t.last_command.is_some()
    });
    assert_eq!(
        row.last_command,
        Some(CommandEnd {
            seq: 1,
            status: Some(3)
        })
    );
    assert_eq!(row.worktree, owner);
    viewer.type_line("sleep 3");
    let before = wait_row(&mut app, handle, shell, "the foreground process", |t| {
        t.foreground.as_deref() == Some("sleep")
    });
    assert!(before.last_activity_ms > before.created_ms, "{before:?}");
    matches_fresh(&fx, &mut app, handle);

    // After a restart: one row, the same terminal and owner, its title and
    // directory and its last activity again, and neither its bell nor its
    // command end again.
    fx.live.kill9();
    fx.live.start();
    let mut after = fx.app();
    let after_handle = after.subscribe(Topic::Index {});
    let row = wait_row(
        &mut after,
        after_handle,
        shell,
        "the row after a restart",
        |t| {
            t.title.as_deref() == Some("my title")
                && t.cwd.as_deref() == Some("/tmp")
                && t.lifecycle == TerminalLifecycle::Running {}
        },
    );
    assert_eq!(terminal_rows(&after, after_handle).len(), 1);
    assert!(row.last_activity_ms >= before.last_activity_ms, "{row:?}");
    assert_eq!((row.worktree, row.run), (owner.clone(), RunSeq(1)));
    assert_eq!((row.bell_seq, row.last_command), (0, None));
    // The connected store takes the new snapshot as its baseline.
    matches_fresh(&fx, &mut app, handle);
    // The next bell is the shim's second.
    viewer.type_line(r"printf '\007'");
    wait_row(&mut app, handle, shell, "the second bell", |t| {
        t.bell_seq == 2
    });

    viewer.type_line("exit 7");
    wait_row(&mut app, handle, shell, "the exit", |t| {
        t.lifecycle
            == TerminalLifecycle::Exited {
                status: Some(7),
                signal: None,
            }
    });
    matches_fresh(&fx, &mut app, handle);

    // An exited shell stays exited across a restart.
    fx.live.kill9();
    fx.live.start();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    let row = wait_row(&mut app, handle, shell, "the row after a restart", |_| true);
    assert_eq!(
        row.lifecycle,
        TerminalLifecycle::Exited {
            status: Some(7),
            signal: None
        }
    );
    assert_eq!(row.worktree, owner);
    matches_fresh(&fx, &mut app, handle);

    // Closing removes it before the Ack.
    app.act(Action::CloseTerminal { terminal: shell });
    assert!(terminal_row(&app, handle, shell).is_none());
}

/// zsh and bash report how the user's commands ended without the user's
/// files asking for it, unless `terminal.shell_integration` is off, and
/// read those files either way.
#[test]
fn a_shell_reports_its_commands_ends() {
    let shells = ["/bin/bash", "/bin/zsh"].map(Path::new);
    for shell in shells.into_iter().filter(|s| s.exists()) {
        for on in [true, false] {
            let fx = Fixture::with_config(&format!(
                "{}  shell_integration: {on}\n",
                shell_config(shell)
            ));
            let home = fx.live.env.home.path();
            fs::write(home.join(".zshrc"), "OWN=read\n").unwrap();
            // The system's prompt can retitle the window, as Arch's does.
            fs::write(
                home.join(".bash_profile"),
                "unset PROMPT_COMMAND\nOWN=read\n",
            )
            .unwrap();
            let mut app = fx.app();
            let handle = app.subscribe(Topic::Index {});
            app.wait("the Index snapshot", |app| index(app, handle).is_some());
            let id = terminal(&app.act(Action::CreateShell {
                worktree: fx.worktree_ref(),
            }));
            wait_row(&mut app, handle, id, "Running", |t| {
                t.lifecycle == TerminalLifecycle::Running {}
            });
            let mut viewer = fx.viewer(id, "1");
            viewer.type_line("sh -c 'exit 3'");
            if on {
                let row = wait_row(&mut app, handle, id, "the command's end", |t| {
                    t.last_command.is_some()
                });
                assert_eq!(
                    row.last_command,
                    Some(CommandEnd {
                        seq: 1,
                        status: Some(3)
                    }),
                    "{shell:?}"
                );
            }
            // Nothing the scripts are told is left for what the shell runs.
            viewer.type_line(
                r#"printf '\033]2;%s-%s\007' "$OWN" "$(env | grep -cE '^(ENV|ZDOTDIR|CHASM_(ZDOTDIR|BASH_ENV))=')""#,
            );
            let row = wait_row(&mut app, handle, id, "the title", |t| {
                t.title.as_deref() == Some("read-0")
            });
            assert_eq!(row.last_command.is_some(), on, "{shell:?}");
        }
    }
}

/// A command run for the user is typed once its shell is at the prompt,
/// all of it at once, so what it runs can't read the rest of it.
fn runs_at_the_prompt(shell: &str, marks: bool) {
    runs_at_the_prompt_with(shell, marks, "");
}

/// [`runs_at_the_prompt`], with `inputrc` as readline's configuration.
fn runs_at_the_prompt_with(shell: &str, marks: bool, inputrc: &str) {
    let shell = Path::new(shell);
    if !shell.exists() {
        return;
    }
    let fx = Fixture::with_config(&format!(
        "{}  shell_integration: {marks}\n",
        shell_config(shell)
    ));
    let home = fx.live.env.home.path();
    // It starts slowly, and reads what is typed ahead.
    let slow = "sleep 0.3; printf 'starting\\n'; sleep 0.3\n";
    for name in [".zshrc", ".bash_profile"] {
        fs::write(home.join(name), slow).unwrap();
    }
    fs::write(home.join(".inputrc"), inputrc).unwrap();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, handle).is_some());
    let id = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    wait_row(&mut app, handle, id, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    let mut viewer = fx.viewer(id, "1");
    let command =
        "echo sta''rt \\\n  of-it\nhead -n 1 >/dev/null\necho \"a\n\tb\" | wc -l\necho fi''n";
    assert!(viewer.run(command, TIMEOUT), "{shell:?}");
    viewer.wait_row("start of-it");
    assert!(!viewer.run("echo early", Duration::ZERO), "{shell:?}");
    viewer.type_line("read by head");
    viewer.wait_row("fin");
    let count = |viewer: &Viewer, text: &str| {
        let rows = viewer.screen().unwrap().text();
        rows.iter().filter(|r| r.trim() == text).count()
    };
    assert_eq!(count(&viewer, "2"), 1, "{:?}", viewer.screen());
    // The shell shows its next prompt a little later. `wanted` only says how
    // long to wait for it.
    let mut again = |command: &str, wanted: bool| {
        let wait = if wanted {
            TIMEOUT
        } else {
            Duration::from_millis(500)
        };
        let until = Instant::now() + wait;
        loop {
            match viewer.run(command, Duration::ZERO) {
                false if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                typed => return typed,
            }
        }
    };
    // fish sends the marks itself.
    let own = shell.ends_with("fish");
    let marked = again("echo sec''ond", marks || own);
    assert_eq!(marked, marks || own, "{shell:?}");
    if !marked {
        return;
    }
    // A builtin that reads runs in the shell's own group.
    assert!(again("read line", true));
    assert!(!again("echo into-read", false), "{shell:?}");
    viewer.type_line("x");
    // Something is typed at the prompt, and the cursor put before it.
    viewer.wait_row("second");
    std::thread::sleep(Duration::from_millis(300));
    viewer.send(&Request::Input(InputEvent::Paste("rm ".into())));
    viewer.send(&Request::Input(InputEvent::Paste("\u{1}".into())));
    assert!(!viewer.run("echo onto-rm", Duration::ZERO), "{shell:?}");
    let rows = viewer.screen().unwrap().text().join("\n");
    assert!(
        !rows.contains("early") && !rows.contains("into-read"),
        "{rows}"
    );
}

#[test]
fn a_command_runs_at_zshs_prompt() {
    runs_at_the_prompt("/bin/zsh", true);
    runs_at_the_prompt("/bin/zsh", false);
}

#[test]
fn a_command_runs_at_bashs_prompt() {
    runs_at_the_prompt("/bin/bash", true);
    runs_at_the_prompt("/bin/bash", false);
}

/// As bash 3.2's never does, which macOS has.
#[test]
fn a_command_runs_at_a_prompt_that_takes_no_whole_pastes() {
    let inputrc = "set enable-bracketed-paste off\n";
    runs_at_the_prompt_with("/bin/bash", true, inputrc);
    runs_at_the_prompt_with("/bin/bash", false, inputrc);
}

/// A startup file that asks for a key isn't answered with a command.
#[test]
fn a_command_isnt_typed_into_a_startup_files_question() {
    let fx = Fixture::with_config(&format!(
        "{}  shell_integration: false\n",
        shell_config(Path::new("/bin/bash"))
    ));
    let home = fx.live.env.home.path();
    let asks = "read -rsn1 -p 'go on? ' key; echo \"got-$key\"\n";
    fs::write(home.join(".bash_profile"), asks).unwrap();
    fs::write(home.join(".inputrc"), "set enable-bracketed-paste off\n").unwrap();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, handle).is_some());
    let id = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    wait_row(&mut app, handle, id, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    let mut viewer = fx.viewer(id, "1");
    viewer.wait_row("go on?");
    assert!(!viewer.run("echo into-read", Duration::from_secs(2)));
    let rows = viewer.screen().unwrap().text().join("\n");
    assert!(!rows.contains("got-"), "{rows}");
}

#[test]
fn a_command_runs_at_fishs_prompt() {
    runs_at_the_prompt("/usr/bin/fish", true);
}

/// A program's desktop notification (OSC 9 or 777) reaches the app once,
/// live, through chasmd, and isn't told again after a restart of chasmd.
#[test]
fn a_programs_notification_reaches_the_app_once() {
    let mut fx = Fixture::new();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, handle).is_some());
    let shell = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    wait_row(&mut app, handle, shell, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    let mut viewer = fx.viewer(shell, "1");
    viewer.type_line(r"printf '\033]777;notify;make;built\007'");
    // Later, so it can't be coalesced with the first.
    viewer.type_line(r"sleep 1.5; printf '\033]9;done\007'");
    app.wait("both notifications", |app| app.notices.len() >= 2);
    let notice = |title: &str, body: &str| (shell, title.to_owned(), body.to_owned());
    assert_eq!(app.notices, [notice("make", "built"), notice("", "done")]);

    // A restarted chasmd takes the shell back and tells only what's new.
    fx.live.kill9();
    fx.live.start();
    let mut after = fx.app();
    let after_handle = after.subscribe(Topic::Index {});
    wait_row(&mut after, after_handle, shell, "the shell again", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    viewer.type_line(r"sleep 1.5; printf '\033]9;again\007'");
    after.wait("the next notification", |app| {
        app.notices.iter().any(|n| n.2 == "again")
    });
    assert_eq!(after.notices, [notice("", "again")]);
}

/// A burst of metadata ends with the row showing the last of it, as a
/// fresh snapshot does. How often rows go out is the publish unit test's.
#[test]
fn a_metadata_burst_converges_on_its_last_state() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, handle).is_some());
    let shell = terminal(&app.act(Action::CreateShell {
        worktree: fx.worktree_ref(),
    }));
    wait_row(&mut app, handle, shell, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    let mut viewer = fx.viewer(shell, "1");
    const N: u32 = 2_000;
    viewer.type_line(&format!(
        r"i=1; while [ $i -le {N} ]; do printf '\033]2;t%d\007\007' $i; i=$((i+1)); done"
    ));
    let want = format!("t{N}");
    wait_row(
        &mut app,
        handle,
        shell,
        "the burst's last title and bell",
        |t| t.title.as_deref() == Some(&want) && t.bell_seq == u64::from(N),
    );
    matches_fresh(&fx, &mut app, handle);
}

/// Counts the directories chasmd records, in a table of the test's.
fn count_cwd_writes(fx: &Fixture) -> impl Fn() -> i64 + use<> {
    fx.live
        .env
        .db()
        .execute_batch(
            "CREATE TABLE cwd_writes (n INTEGER); \
             CREATE TRIGGER cwd_written AFTER UPDATE OF reported_cwd ON terminal_runs \
             BEGIN INSERT INTO cwd_writes VALUES (1); END;",
        )
        .unwrap();
    let db = fx.live.env.db();
    move || {
        db.query_row("SELECT count(*) FROM cwd_writes", [], |r| r.get(0))
            .unwrap()
    }
}

/// The OSC 7 sequence reporting `dir`, for `printf`.
fn osc7(dir: &Path) -> String {
    let url = dir.to_str().unwrap().replace(' ', "%%20");
    format!(r"\033]7;file://localhost{url}\007")
}

#[test]
fn a_reported_directory_outlives_its_shell_and_chasmd() {
    let mut fx = Fixture::remaining();
    let writes = count_cwd_writes(&fx);
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, handle).is_some());
    let owner = fx.worktree_ref();
    let shell = terminal(&app.act(Action::CreateShell {
        worktree: owner.clone(),
    }));
    wait_row(&mut app, handle, shell, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    let sub = fx.worktree.join("sub dir");
    fs::create_dir(&sub).unwrap();
    let mut viewer = fx.viewer(shell, "1");
    viewer.type_line(&format!("cd 'sub dir'; printf '{}'", osc7(&sub)));
    wait_row(&mut app, handle, shell, "the reported directory", |t| {
        t.cwd.as_deref() == sub.to_str()
    });
    assert_eq!(writes(), 1);

    // A flood of changing directories, then the worktree's: a few writes.
    let start = Instant::now();
    viewer.type_line(&format!(
        r"i=0; while [ $i -lt 20000 ]; do printf '{}{}'; i=$((i+1)); done; printf '{}'",
        osc7(Path::new("/a")),
        osc7(Path::new("/b")),
        osc7(&fx.worktree),
    ));
    wait_row(&mut app, handle, shell, "the flood's last directory", |t| {
        t.cwd.as_deref() == fx.worktree.to_str()
    });
    let bound = i64::try_from(start.elapsed().as_millis() / 250).unwrap() + 3;
    let flooded = writes();
    assert!(
        flooded - 1 <= bound,
        "{flooded} writes in {:?}",
        start.elapsed()
    );
    // Another host's directory, and a repeat of the recorded one, record
    // nothing.
    viewer.type_line(&format!(
        r"printf '\033]7;file://elsewhere.invalid/x\007{}\033]2;done\007'",
        osc7(&fx.worktree)
    ));
    wait_row(&mut app, handle, shell, "the title", |t| {
        t.title.as_deref() == Some("done")
    });
    assert_eq!(writes(), flooded);
    assert_eq!(
        terminal_row(&app, handle, shell).unwrap().cwd.as_deref(),
        fx.worktree.to_str()
    );

    // The last directory reported just before the shell exits.
    viewer.type_line(&format!("printf '{}'; exit 0", osc7(&sub)));
    wait_row(&mut app, handle, shell, "the exit", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });

    // With no shim to replay it, the row has it after a restart.
    fx.live.kill9();
    fx.live.start();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    let row = wait_row(&mut app, handle, shell, "the row after a restart", |_| true);
    assert_eq!(row.cwd.as_deref(), sub.to_str(), "{row:?}");
    assert_eq!(row.worktree, owner);
    let db = fx.live.env.db();
    assert_eq!(
        reopen_cwd(&db, shell, RunSeq(1)).unwrap(),
        Some(ReopenCwd {
            path: sub.to_str().unwrap().into(),
            worktree: fx.worktree.to_str().unwrap().into(),
        })
    );
    assert_eq!(reopen_cwd(&db, shell, RunSeq(2)).unwrap(), None);
}

#[test]
fn a_new_run_reports_its_own_directory() {
    let fx = Fixture::remaining();
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, handle).is_some());
    let popup = terminal(&app.act(Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    }));
    wait_row(&mut app, handle, popup, "Running", |t| {
        t.lifecycle == TerminalLifecycle::Running {}
    });
    let mut viewer = fx.viewer(popup, "1");
    viewer.type_line(&format!(
        "cd /tmp; printf '{}'; exit 0",
        osc7(Path::new("/tmp"))
    ));
    wait_row(&mut app, handle, popup, "the exit", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    app.act(Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    });
    let row = wait_row(&mut app, handle, popup, "run 2", |t| {
        t.run == RunSeq(2) && t.lifecycle == TerminalLifecycle::Running {}
    });
    assert_eq!(row.cwd, None);
    let db = fx.live.env.db();
    assert_eq!(
        reopen_cwd(&db, popup, RunSeq(1)).unwrap().unwrap().path,
        "/tmp"
    );
    assert_eq!(
        reopen_cwd(&db, popup, RunSeq(2)).unwrap(),
        Some(ReopenCwd {
            path: fx.worktree.to_str().unwrap().into(),
            worktree: fx.worktree.to_str().unwrap().into(),
        })
    );
}

/// `handle`'s `Workspace` view, once its snapshot is in.
fn workspace(app: &App, handle: TopicHandle) -> Option<chasm_client::WorkspaceView> {
    let topic = app.store.get(handle).filter(|t| t.is_current())?;
    match &topic.view {
        TopicView::Workspace(view) => Some(view.clone()),
        _ => None,
    }
}

fn subscribe_workspace(fx: &Fixture) -> (App, TopicHandle) {
    let mut app = fx.app();
    let handle = app.subscribe(Topic::Workspace {});
    app.wait("the Workspace snapshot", |app| {
        workspace(app, handle).is_some()
    });
    (app, handle)
}

fn layout_action(
    app: &mut App,
    action: chasm_protocol::layout::LayoutAction,
) -> Result<Option<Created>, Rejection> {
    match app.act(Action::Layout(action)) {
        ActResult::Done { created, .. } => Ok(created),
        ActResult::Rejected { reason } => Err(reason),
    }
}

#[test]
fn layouts_are_stored_published_and_survive_restarts() {
    use chasm_protocol::layout::{
        Axis, Binding, LayoutAction as L, LayoutRev, LayoutTarget, Node, PlaceResource, Placed,
        Placement, Ratio, Side,
    };
    let mut fx = Fixture::new();
    let (mut app, handle) = subscribe_workspace(&fx);
    let owner = fx.worktree_ref();
    let target = |rev: Option<u64>| LayoutTarget {
        worktree: owner.clone(),
        base_rev: rev.map(LayoutRev),
    };
    let t1 = terminal(&app.act(Action::CreateShell {
        worktree: owner.clone(),
    }));
    let popup = terminal(&app.act(Action::EnsurePopup {
        worktree: owner.clone(),
    }));
    let layout = |app: &App| workspace(app, handle).and_then(|w| w.layouts.get(&owner).cloned());

    // A shell CreateShell made has its own tab, in before the Ack.
    let l = layout(&app).expect("the layout before the Ack");
    let (window, p1) = l
        .find(&Binding::Terminal { terminal: t1 })
        .expect("the shell's tab");
    assert_eq!((l.rev, l.active), (LayoutRev(1), Some(window)));
    let place = |rev, terminal, at| L::Place {
        target: target(rev),
        resource: PlaceResource::Existing {
            binding: Binding::Terminal { terminal },
        },
        at,
    };
    let tab = Placement::NewTab {
        name: None,
        activate: false,
    };
    // A popup stays outside, and a binding is shown once.
    assert_eq!(
        layout_action(&mut app, place(Some(1), popup, tab.clone())),
        Err(Rejection::NotPlaceable {})
    );
    assert_eq!(
        layout_action(&mut app, place(Some(1), t1, tab.clone())),
        Err(Rejection::AlreadyPlaced {})
    );

    let split = Placement::Split {
        window,
        pane: p1,
        axis: Axis::LeftRight,
        side: Side::After,
    };
    let Ok(Some(Created::Placed {
        pane: p2,
        resource: Placed::Terminal { terminal: t2, .. },
        ..
    })) = layout_action(
        &mut app,
        L::Place {
            target: target(Some(1)),
            resource: PlaceResource::Shell { cwd: None },
            at: split,
        },
    )
    else {
        panic!()
    };
    let Node::Split { divider, .. } = layout(&app).unwrap().windows[0].root.clone() else {
        panic!()
    };
    let ratio = |rev, divider| L::SetRatio {
        target: target(Some(rev)),
        window,
        divider,
        ratio: Ratio::new(300).unwrap(),
    };
    layout_action(&mut app, ratio(2, divider)).unwrap();
    // A stale revision and a divider that isn't there are refused.
    assert_eq!(
        layout_action(&mut app, ratio(2, divider)),
        Err(Rejection::LayoutConflict {
            current: Some(LayoutRev(3))
        })
    );
    assert_eq!(
        layout_action(
            &mut app,
            ratio(3, chasm_protocol::DividerId(ulid::Ulid::generate()))
        ),
        Err(Rejection::NotFound {})
    );
    // Selecting another pane unzooms, so select before zooming.
    for action in [
        L::SelectPane {
            target: target(Some(3)),
            window,
            pane: p1,
        },
        L::SetZoom {
            target: target(Some(4)),
            window,
            zoomed: true,
        },
        L::RenameTab {
            target: target(Some(5)),
            window,
            name: Some("servers".into()),
        },
        L::SelectWorktree {
            worktree: owner.clone(),
            base_rev: None,
        },
    ] {
        layout_action(&mut app, action).unwrap();
    }
    let before = layout(&app).unwrap();
    assert_eq!(before.rev, LayoutRev(6));
    let w = &before.windows[0];
    assert_eq!(
        (w.name.as_deref(), w.zoomed, w.selected),
        (Some("servers"), true, p1)
    );
    assert!(matches!(&w.root, Node::Split { ratio, .. } if ratio.get() == 300));
    assert_eq!(
        w.root.binding(p2),
        Some(&Binding::Terminal { terminal: t2 })
    );
    let selection = workspace(&app, handle).unwrap().selection.unwrap();
    assert_eq!(selection.worktree.as_ref(), Some(&owner));
    // The deltas alone built what a fresh subscription shows.
    let (fresh, fresh_handle) = subscribe_workspace(&fx);
    assert_eq!(workspace(&fresh, fresh_handle), workspace(&app, handle));

    // A further snapshot for a new UI state keeps the rows.
    app.act(Action::SetUiState {
        ui_state: "{}".into(),
        profile: None,
    });
    let view = workspace(&app, handle).unwrap();
    assert_eq!(view.ui_state.as_deref(), Some("{}"));
    assert_eq!(view.layouts.get(&owner), Some(&before));
    let (fresh, fresh_handle) = subscribe_workspace(&fx);
    assert_eq!(workspace(&fresh, fresh_handle).as_ref(), Some(&view));

    // After a restart: the same records, and the next edit goes higher.
    fx.live.kill9();
    fx.live.start();
    let (mut after, after_handle) = subscribe_workspace(&fx);
    let restored = workspace(&after, after_handle).unwrap();
    assert_eq!(restored, view);
    layout_action(
        &mut after,
        L::SetZoom {
            target: target(Some(6)),
            window,
            zoomed: false,
        },
    )
    .unwrap();
    let edited = workspace(&after, after_handle).unwrap();
    assert_eq!(edited.layouts[&owner].rev, LayoutRev(7));
    // The store connected across the restart agrees with a fresh one.
    app.wait("the old store to catch up", |app| {
        workspace(app, handle).as_ref() == Some(&edited)
    });
}

fn placed(
    created: Result<Option<Created>, Rejection>,
) -> (
    chasm_model::WindowId,
    chasm_model::PaneId,
    chasm_protocol::layout::Placed,
) {
    match created {
        Ok(Some(Created::Placed {
            window,
            pane,
            resource,
            ..
        })) => (window, pane, resource),
        other => panic!("not placed: {other:?}"),
    }
}

fn placed_terminal(resource: &chasm_protocol::layout::Placed) -> TerminalId {
    match resource {
        chasm_protocol::layout::Placed::Terminal { terminal, run } => {
            assert_eq!(*run, RunSeq(1));
            *terminal
        }
        other => panic!("{other:?}"),
    }
}

fn count(fx: &Fixture, table: &str) -> i64 {
    fx.live
        .env
        .db()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

/// A shell made in a pane is never in the `Index` without the layout
/// showing it: the sidebar lists a shell no tab shows as a line of its
/// own, so an app drawing between the two would list the new shell there
/// for a frame.
#[test]
fn a_placed_shell_s_row_never_precedes_its_pane() {
    use chasm_protocol::layout::{
        Axis, Binding, LayoutAction as L, LayoutRev, LayoutTarget, PlaceResource, Placement, Side,
    };
    let fx = Fixture::new();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, ix).is_some());
    let owner = fx.worktree_ref();
    // After every event: each shell row is in a pane.
    let check = |app: &App| {
        let layout = workspace(app, ws).and_then(|w| w.layouts.get(&owner).cloned());
        for t in terminal_rows(app, ix) {
            let binding = Binding::Terminal { terminal: t.id };
            assert!(
                layout.as_ref().is_some_and(|l| l.find(&binding).is_some()),
                "shell {} is in the Index but in no pane",
                t.id
            );
        }
    };

    let first = app.act_each(
        Action::CreateShell {
            worktree: owner.clone(),
        },
        check,
    );
    let t1 = terminal(&first);
    let (window, pane) = workspace(&app, ws)
        .and_then(|w| w.layouts.get(&owner).cloned())
        .and_then(|l| l.find(&Binding::Terminal { terminal: t1 }))
        .expect("the shell's tab");
    let split = app.act_each(
        Action::Layout(L::Place {
            target: LayoutTarget {
                worktree: owner.clone(),
                base_rev: Some(LayoutRev(1)),
            },
            resource: PlaceResource::Shell { cwd: None },
            at: Placement::Split {
                window,
                pane,
                axis: Axis::LeftRight,
                side: Side::After,
            },
        }),
        check,
    );
    let (_, _, resource) = placed(match split {
        ActResult::Done { created, .. } => Ok(created),
        ActResult::Rejected { reason } => Err(reason),
    });
    let t2 = placed_terminal(&resource);
    assert!(terminal_row(&app, ix, t2).is_some());
}

#[test]
fn panes_create_and_close_their_resources() {
    use chasm_protocol::layout::{
        Axis, LayoutAction as L, LayoutRev, LayoutTarget, PlaceResource, Placed, Placement, Side,
    };
    let mut fx = Fixture::new();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let owner = fx.worktree_ref();
    let target = |rev: Option<u64>| LayoutTarget {
        worktree: owner.clone(),
        base_rev: rev.map(LayoutRev),
    };
    let layout = |app: &App| workspace(app, ws).and_then(|w| w.layouts.get(&owner).cloned());
    let shell = || PlaceResource::Shell { cwd: None };
    let split = |window, pane, axis| Placement::Split {
        window,
        pane,
        axis,
        side: Side::After,
    };

    // A shell in a new tab: its row and its pane are in by the Ack.
    let (window, p1, r1) = placed(layout_action(
        &mut app,
        L::Place {
            target: target(None),
            resource: shell(),
            at: Placement::NewTab {
                name: None,
                activate: false,
            },
        },
    ));
    let t1 = placed_terminal(&r1);
    assert!(terminal_row(&app, ix, t1).is_some());
    assert_eq!(layout(&app).unwrap().rev, LayoutRev(1));
    let pid1 = fx.child_pid(t1, "1");

    // An agent beside it, its reply lost: the retry names the same pane
    // and session.
    let agent = L::Place {
        target: target(Some(1)),
        resource: PlaceResource::Agent {
            cwd: None,
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
            last_picked: false,
        },
        at: split(window, p1, Axis::LeftRight),
    };
    let lost = chasm_client::new_action_id();
    act_and_hang_up(&fx, lost, Action::Layout(agent.clone()));
    let replayed = app.act_as(lost, Action::Layout(agent.clone()));
    let ActResult::Done {
        created:
            Some(Created::Placed {
                pane: p2,
                resource: Placed::Agent { session },
                ..
            }),
        ..
    } = replayed.clone()
    else {
        panic!("{replayed:?}")
    };
    // The replay's Ack comes after the session's row and its pane.
    assert!(app.summary(ix, session).is_some());
    assert_eq!(
        layout(&app).unwrap().windows[0].root.binding(p2),
        Some(&chasm_protocol::layout::Binding::Agent { session })
    );
    assert_eq!(count(&fx, "sessions"), 1);
    let session_dir = fx
        .live
        .env
        .paths
        .data_dir
        .join("sessions")
        .join(session.to_string());
    assert!(session_dir.join("runs").is_dir());
    let draft = app.act(Action::SetDraft {
        attachments: Vec::new(),
        session,
        text: "keep me".into(),
        base_rev: chasm_protocol::DraftRev(0),
    });
    assert!(matches!(draft, ActResult::Done { .. }), "{draft:?}");

    // A shell below the agent.
    let (_, p3, r3) = placed(layout_action(
        &mut app,
        L::Place {
            target: target(Some(2)),
            resource: shell(),
            at: split(window, p2, Axis::TopBottom),
        },
    ));
    let t3 = placed_terminal(&r3);
    let pid3 = fx.child_pid(t3, "1");

    // Rejected placements create nothing: a pane that isn't there, a
    // directory outside the worktree.
    let rows = (count(&fx, "terminals"), count(&fx, "sessions"));
    let gone = chasm_model::PaneId(ulid::Ulid::generate());
    for resource in [
        shell(),
        PlaceResource::Agent {
            cwd: None,
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
            last_picked: false,
        },
    ] {
        assert_eq!(
            layout_action(
                &mut app,
                L::Place {
                    target: target(Some(3)),
                    resource,
                    at: split(window, gone, Axis::LeftRight),
                },
            ),
            Err(Rejection::NotFound {})
        );
    }
    let elsewhere = fx.live.env.home.path().to_str().unwrap().to_owned();
    assert_eq!(
        layout_action(
            &mut app,
            L::Place {
                target: target(Some(3)),
                resource: PlaceResource::Agent {
                    cwd: Some(elsewhere),
                    harness: chasm_model::Harness::Claude,
                    ask_approvals: false,
                    last_picked: false,
                },
                at: split(window, p1, Axis::LeftRight),
            },
        ),
        Err(Rejection::NotPlaceable {})
    );
    assert_eq!((count(&fx, "terminals"), count(&fx, "sessions")), rows);
    // Only the placed session left a directory.
    let sessions: Vec<_> = fs::read_dir(fx.live.env.paths.data_dir.join("sessions"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(sessions.len(), 3, "{sessions:?}");
    // A subdirectory of the worktree starts the shell there.
    let sub = fx.worktree.join("sub dir");
    fs::create_dir(&sub).unwrap();
    let (_, p4, r4) = placed(layout_action(
        &mut app,
        L::Place {
            target: target(Some(3)),
            resource: PlaceResource::Shell {
                cwd: Some(sub.to_str().unwrap().into()),
            },
            at: split(window, p1, Axis::TopBottom),
        },
    ));
    let t4 = placed_terminal(&r4);
    fx.child_pid(t4, "1");
    let mut viewer = fx.viewer(t4, "1");
    viewer.type_line("echo \"at:$(basename \"$(pwd)\")\"");
    assert_eq!(viewer.wait_row("at:"), "sub dir");

    // Closing a pane ends its shell and promotes its sibling.
    layout_action(
        &mut app,
        L::ClosePane {
            target: target(Some(4)),
            window,
            pane: p3,
        },
    )
    .unwrap();
    assert!(terminal_row(&app, ix, t3).is_none());
    let l = layout(&app).unwrap();
    assert_eq!(l.windows[0].root.leaves().len(), 3);
    assert_eq!(
        l.windows[0].root.binding(p2),
        Some(&chasm_protocol::layout::Binding::Agent { session })
    );
    wait_until("the closed pane's shell to end", || !alive(pid3));
    assert!(alive(pid1));

    // A shell that exits by itself closes, and its pane goes.
    outlast_start();
    viewer.type_line("exit");
    app.wait("the exited shell and its pane to go", |app| {
        layout(app).is_some_and(|l| l.rev == LayoutRev(6)) && terminal_row(app, ix, t4).is_none()
    });
    assert!(layout(&app).unwrap().windows[0].root.binding(p4).is_none());

    // After a restart, the lost action still names its pane and session.
    fx.live.kill9();
    fx.live.start();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    assert_eq!(app.act_as(lost, Action::Layout(agent)), replayed);
    assert_eq!(count(&fx, "sessions"), 1);
    assert_eq!(fx.child_pid(t1, "1"), pid1);

    // A second live shell in the tab, and one in another tab.
    let (_, _, r5) = placed(layout_action(
        &mut app,
        L::Place {
            target: target(Some(6)),
            resource: shell(),
            at: split(window, p1, Axis::TopBottom),
        },
    ));
    let t5 = placed_terminal(&r5);
    let pid5 = fx.child_pid(t5, "1");
    let (other, _, r6) = placed(layout_action(
        &mut app,
        L::Place {
            target: target(Some(7)),
            resource: shell(),
            at: Placement::NewTab {
                name: None,
                activate: false,
            },
        },
    ));
    let t6 = placed_terminal(&r6);
    let pid6 = fx.child_pid(t6, "1");

    // Closing the tab ends all its shells; the session and its draft stay.
    layout_action(
        &mut app,
        L::CloseTab {
            target: target(Some(8)),
            window,
        },
    )
    .unwrap();
    assert!(terminal_row(&app, ix, t1).is_none());
    assert!(terminal_row(&app, ix, t5).is_none());
    assert!(terminal_row(&app, ix, t6).is_some());
    let l = layout(&app).unwrap();
    assert_eq!(
        l.windows.iter().map(|w| w.id).collect::<Vec<_>>(),
        vec![other]
    );
    wait_until("the closed tab's shells to end", || {
        !alive(pid1) && !alive(pid5)
    });
    assert!(alive(pid6));
    assert!(app.summary(ix, session).is_some());
    let draft: String = fx
        .live
        .env
        .db()
        .query_row(
            "SELECT text FROM drafts WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(draft, "keep me");
    // The detached session opens in a new tab.
    let (_, _, resource) = placed(layout_action(
        &mut app,
        L::OpenAgent {
            target: target(Some(9)),
            session,
        },
    ));
    assert_eq!(resource, Placed::Agent { session });

    let (fresh, fresh_ws) = subscribe_workspace(&fx);
    assert_eq!(workspace(&fresh, fresh_ws), workspace(&app, ws));
    matches_fresh(&fx, &mut app, ix);
}

#[test]
fn a_shell_placed_before_a_crash_fails_visibly_in_its_pane() {
    use chasm_protocol::layout::{LayoutAction as L, LayoutTarget, PlaceResource, Placement};
    // A shim that never starts its child: chasmd stops after the commit and
    // before the shell runs. (chasmd stopping before it spawns the shim is
    // a reserved run without a directory, as in
    // `failed_starts_are_visible_and_survive_restarts`.)
    let mut fx = Fixture::new();
    let stalled = fx.live.fake.path().join("stalled-shim");
    support::live::link_script(&stalled, "#!/bin/sh\necho $$ > \"$0.pid\"\nexec sleep 60\n");
    let pid = stalled.with_extension("pid");
    let stalled: &'static str = Box::leak(stalled.to_str().unwrap().to_owned().into_boxed_str());
    fx.live.vars.push(("CHASM_SHIM_BIN", stalled));
    fx.live.kill9();
    fx.live.start();
    let place = Action::Layout(L::Place {
        target: LayoutTarget {
            worktree: fx.worktree_ref(),
            base_rev: None,
        },
        resource: PlaceResource::Shell { cwd: None },
        at: Placement::NewTab {
            name: None,
            activate: true,
        },
    });
    let id = chasm_client::new_action_id();
    act_and_hang_up(&fx, id, place.clone());
    let shim = crate::worktrees::wait_for_pid("the stalled shim", &pid);
    fx.live.kill9();
    fx.live.vars.pop();
    // SAFETY: no preconditions.
    unsafe { libc::kill(shim, libc::SIGKILL) };
    fx.live.start();

    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let result = app.act_as(id, place);
    let ActResult::Done {
        created: Some(Created::Placed { pane, resource, .. }),
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    let terminal = placed_terminal(&resource);
    let status = fx.settled(terminal, "1");
    assert_eq!(status.state, RunState::SpawnFailed, "{status:?}");
    let row = wait_row(&mut app, ix, terminal, "the failed start", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Failed { .. })
    });
    assert_eq!(row.run, RunSeq(1));
    let layout = workspace(&app, ws).unwrap().layouts[&fx.worktree_ref()].clone();
    assert_eq!(
        layout.windows[0].root.binding(pane),
        Some(&chasm_protocol::layout::Binding::Terminal { terminal })
    );
    assert_eq!(count(&fx, "terminals"), 1);
    assert!(fx.run(terminal, "2").is_none());
}

/// The parent of process `pid`.
fn parent(pid: i32) -> i32 {
    let out = Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn reopen(terminal: TerminalId, run: u32, fallback_to_worktree: bool) -> Action {
    Action::ReopenTerminal {
        terminal,
        expected_run: RunSeq(run),
        fallback_to_worktree,
    }
}

fn rejection(result: ActResult) -> Rejection {
    match result {
        ActResult::Rejected { reason } => reason,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_ended_pane_reopens_a_shell_where_it_was() {
    use chasm_protocol::layout::{
        Binding, LayoutAction as L, LayoutTarget, PlaceResource, Placement,
    };
    let mut fx = Fixture::remaining();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let owner = fx.worktree_ref();
    let (_, pane, resource) = placed(layout_action(
        &mut app,
        L::Place {
            target: LayoutTarget {
                worktree: owner.clone(),
                base_rev: None,
            },
            resource: PlaceResource::Shell { cwd: None },
            at: Placement::NewTab {
                name: None,
                activate: false,
            },
        },
    ));
    let shell = placed_terminal(&resource);
    let pid = fx.child_pid(shell, "1");
    let layout = |app: &App| workspace(app, ws).and_then(|w| w.layouts.get(&owner).cloned());
    let before = layout(&app).unwrap();

    // A shell still running can't be reopened.
    assert_eq!(
        rejection(app.act(reopen(shell, 1, false))),
        Rejection::RunNotEnded {}
    );

    let sub = fx.worktree.join("sub dir");
    fs::create_dir(&sub).unwrap();
    let mut viewer = fx.viewer(shell, "1");
    viewer.type_line(&format!("cd 'sub dir'; printf '{}'", osc7(&sub)));
    wait_row(&mut app, ix, shell, "the reported directory", |t| {
        t.cwd.as_deref() == sub.to_str()
    });
    drop(viewer);

    // A reboot: chasmd, the shim and the shell are gone; the pane stays,
    // showing how the run ended, and nothing starts by itself.
    let shim = parent(pid);
    fx.live.kill9();
    // SAFETY: no preconditions.
    unsafe {
        libc::kill(shim, libc::SIGKILL);
        libc::kill(-pid, libc::SIGKILL);
    }
    wait_until("the shim and shell to die", || !alive(shim) && !alive(pid));
    fx.live.start();
    let (mut app, ws) = subscribe_workspace(&fx);
    let layout = |app: &App| workspace(app, ws).and_then(|w| w.layouts.get(&owner).cloned());
    let ix = app.subscribe(Topic::Index {});
    let row = wait_row(&mut app, ix, shell, "the ended run", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Failed { .. })
    });
    assert_eq!(row.run, RunSeq(1));
    assert_eq!(layout(&app).unwrap(), before);
    assert!(fx.run(shell, "2").is_none());

    // Two reopens of run 1 race: one starts run 2, the other is stale.
    let ids = [chasm_client::new_action_id(), chasm_client::new_action_id()];
    let results: Vec<ActResult> = std::thread::scope(|s| {
        let racers: Vec<_> = ids
            .iter()
            .map(|id| {
                let mut racer = fx.app();
                s.spawn(move || racer.act_as(*id, reopen(shell, 1, false)))
            })
            .collect();
        racers.into_iter().map(|r| r.join().unwrap()).collect()
    });
    let done = ActResult::Done {
        created: Some(Created::Terminal { terminal: shell }),
        draft_rev: None,
    };
    let won = results
        .iter()
        .position(|r| *r == done)
        .expect("one reopens");
    assert_eq!(
        results[1 - won],
        ActResult::Rejected {
            reason: Rejection::StaleRun { current: RunSeq(2) }
        }
    );
    let row = wait_row(&mut app, ix, shell, "run 2", |t| {
        t.run == RunSeq(2) && t.lifecycle == TerminalLifecycle::Running {}
    });
    assert_eq!(row.cwd, None);
    let pid2 = fx.child_pid(shell, "2");
    assert_ne!(pid2, pid);
    let mut viewer = fx.viewer(shell, "2");
    viewer.type_line(r#"printf 'P=%s\n' "$(pwd -P)""#);
    assert_eq!(viewer.wait_row("P="), sub.to_str().unwrap());
    let intent: Intent = session_dir::read_json(&fx.live.dir(&shell.to_string(), "2"), INTENT)
        .unwrap()
        .unwrap();
    assert_eq!(intent.argv, ["/bin/sh", "-l"]);
    // The same pane shows it.
    assert_eq!(layout(&app).unwrap(), before);
    assert!(
        before
            .find(&Binding::Terminal { terminal: shell })
            .is_some_and(|(_, p)| p == pane)
    );

    // Replaying the winner changes nothing.
    assert_eq!(app.act_as(ids[won], reopen(shell, 1, false)), done);
    assert_eq!(fx.child_pid(shell, "2"), pid2);
    assert!(fx.run(shell, "3").is_none());

    // The directory run 2 reported gone, it can't reopen there, nor where
    // it started; the rejection names the worktree, where it can.
    let gone = fx.worktree.join("gone");
    fs::create_dir(&gone).unwrap();
    viewer.type_line(&format!(
        "cd {}; printf '{}'; exit 0",
        gone.display(),
        osc7(&gone)
    ));
    wait_row(&mut app, ix, shell, "run 2's exit", |t| {
        t.run == RunSeq(2) && matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    drop(viewer);
    fs::remove_dir(&gone).unwrap();
    assert!(sub.is_dir());
    assert_eq!(
        rejection(app.act(reopen(shell, 2, false))),
        Rejection::CwdGone {
            path: gone.to_str().unwrap().into(),
            worktree: fx.worktree.to_str().unwrap().into(),
        }
    );
    assert!(fx.run(shell, "3").is_none());
    assert_eq!(app.act(reopen(shell, 2, true)), done);
    wait_row(&mut app, ix, shell, "run 3", |t| t.run == RunSeq(3));
    fx.child_pid(shell, "3");
    let mut viewer = fx.viewer(shell, "3");
    viewer.type_line(r#"printf 'P=%s\n' "$(pwd -P)""#);
    assert_eq!(viewer.wait_row("P="), fx.worktree.to_str().unwrap());

    // A directory reported just before the shell exits, within the write
    // interval of the one before it, is where a reopen sent as soon as
    // the end is recorded starts.
    let (a, b) = (fx.worktree.join("a"), fx.worktree.join("b"));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    viewer.type_line(&format!("printf '{}{}'; exit 0", osc7(&a), osc7(&b)));
    let deadline = Instant::now() + TIMEOUT;
    let result = loop {
        match app.act(reopen(shell, 3, false)) {
            ActResult::Rejected {
                reason: Rejection::RunNotEnded {},
            } if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            result => break result,
        }
    };
    assert_eq!(result, done);
    drop(viewer);
    fx.child_pid(shell, "4");
    let mut viewer = fx.viewer(shell, "4");
    viewer.type_line(r#"printf 'P=%s\n' "$(pwd -P)""#);
    assert_eq!(viewer.wait_row("P="), b.to_str().unwrap());
    drop(viewer);

    // An unknown terminal, a shell no pane shows (a popup), and a closed
    // one, aren't reopened.
    assert_eq!(
        rejection(app.act(reopen(TerminalId(ulid::Ulid::generate()), 1, false))),
        Rejection::NotFound {}
    );
    let loose = terminal(&app.act(Action::EnsurePopup {
        worktree: owner.clone(),
    }));
    let loose_pid = fx.child_pid(loose, "1");
    // SAFETY: no preconditions.
    unsafe { libc::kill(loose_pid, libc::SIGKILL) };
    wait_row(&mut app, ix, loose, "the loose shell's exit", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert_eq!(
        rejection(app.act(reopen(loose, 1, false))),
        Rejection::NotFound {}
    );
    app.act(Action::CloseTerminal { terminal: shell });
    assert_eq!(
        rejection(app.act(reopen(shell, 4, false))),
        Rejection::NotFound {}
    );
}

fn new_session(app: &mut App, cwd: &Path) -> chasm_model::SessionId {
    match app.act(Action::NewSession {
        parent: None,
        harness: chasm_model::Harness::Claude,
        cwd: cwd.to_str().unwrap().to_owned(),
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
    }
}

#[test]
fn resources_made_outside_the_layout_path_get_tabs_that_survive_restarts() {
    use chasm_protocol::layout::{Binding, LayoutAction as L, LayoutRev, LayoutTarget};
    let mut fx = Fixture::new();
    let owner = fx.worktree_ref();
    let (mut app, handle) = subscribe_workspace(&fx);
    let tabs = |app: &App, handle| {
        let layout = workspace(app, handle).and_then(|w| w.layouts.get(&owner).cloned());
        let bindings: Vec<Binding> = layout.iter().flat_map(|l| l.bindings()).cloned().collect();
        (layout, bindings)
    };
    // Created outside the layout path, each has a tab by its Ack.
    let shell = Binding::Terminal {
        terminal: terminal(&app.act(Action::CreateShell {
            worktree: owner.clone(),
        })),
    };
    assert_eq!(tabs(&app, handle).1, std::slice::from_ref(&shell));
    let agent = Binding::Agent {
        session: new_session(&mut app, &fx.worktree),
    };
    assert_eq!(tabs(&app, handle).1, [shell.clone(), agent.clone()]);
    let loose = Binding::Agent {
        session: new_session(&mut app, fx.worktree.parent().unwrap()),
    };
    let popup = Binding::Terminal {
        terminal: terminal(&app.act(Action::EnsurePopup {
            worktree: owner.clone(),
        })),
    };
    // Its run lives on across chasmd's restarts, so it is adopted.
    fs::write(fx.live.fake.path().join("script-default"), "### hang\n").unwrap();
    let Response::SessionStarted { session_id, .. } = fx.live.ctl(Ctl::SessionNew {
        cwd: fx.worktree.clone(),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) else {
        panic!()
    };
    let started = Binding::Agent {
        session: session_id.parse().unwrap(),
    };
    let all = [shell.clone(), agent.clone(), started.clone()];
    app.wait("the started session's tab", |app| {
        tabs(app, handle).1 == all
    });
    // What the deltas built is what a fresh subscription shows.
    let (fresh, fresh_handle) = subscribe_workspace(&fx);
    assert_eq!(workspace(&fresh, fresh_handle), workspace(&app, handle));
    drop(fresh);

    let (layout, _) = tabs(&app, handle);
    let layout = layout.unwrap();
    let view = workspace(&app, handle).unwrap();
    for b in [&loose, &popup] {
        assert!(view.layouts.values().all(|l| l.find(b).is_none()));
    }

    // A closed tab stays closed across a restart; nothing else changes.
    let (agent_window, _) = layout.find(&agent).unwrap();
    layout_action(
        &mut app,
        L::CloseTab {
            target: LayoutTarget {
                worktree: owner.clone(),
                base_rev: Some(layout.rev),
            },
            window: agent_window,
        },
    )
    .unwrap();
    let before = workspace(&app, handle).unwrap();
    drop(app);
    fx.live.kill9();
    fx.live.start();
    let (app, handle) = subscribe_workspace(&fx);
    let after = workspace(&app, handle).unwrap();
    assert_eq!(after.layouts, before.layouts);
    assert_eq!(after.selection, before.selection);
    assert_eq!(after.layouts[&owner].rev, LayoutRev(layout.rev.0 + 1));
}

/// A command gets the environment direnv gives its directory, as a shell
/// started there would have; an interactive shell leaves that to the
/// user's own hook, so direnv isn't run for it.
#[test]
fn a_command_gets_direnv_s_environment_and_a_shell_does_not_run_direnv() {
    use chasm_protocol::layout::{LayoutAction as L, LayoutTarget, PlaceResource, Placement};
    let bin = tempfile::tempdir().unwrap();
    let script = bin.path().join("direnv");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\npwd >> '{}/calls'\necho '{{\"GH_HOST\":\"ghe.example.com\"}}'\n",
            bin.path().display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path: &'static str =
        Box::leak(format!("{}:/usr/bin:/bin", bin.path().display()).into_boxed_str());
    let fx = Fixture::with_chasmd_vars(&shell_config(Path::new("/bin/sh")), &[("PATH", path)]);
    let (mut app, ws) = subscribe_workspace(&fx);
    let owner = fx.worktree_ref();
    let _shell = placed(layout_action(
        &mut app,
        L::Place {
            target: LayoutTarget {
                worktree: owner.clone(),
                base_rev: None,
            },
            resource: PlaceResource::Shell { cwd: None },
            at: Placement::NewTab {
                name: None,
                activate: true,
            },
        },
    ));
    let calls = || fs::read_to_string(bin.path().join("calls")).unwrap_or_default();
    assert_eq!(calls(), "", "an interactive shell doesn't run direnv");

    let rev = workspace(&app, ws).unwrap().layouts[&owner].rev;
    placed(layout_action(
        &mut app,
        L::Place {
            target: LayoutTarget {
                worktree: owner,
                base_rev: Some(rev),
            },
            resource: PlaceResource::Command {
                command: "echo \"$GH_HOST\" > out".into(),
                cwd: None,
                remain_on_exit: true,
                env: Vec::new(),
            },
            at: Placement::NewTab {
                name: None,
                activate: false,
            },
        },
    ));
    let out = fx.worktree.join("out");
    wait_until("the command's output", || out.exists());
    wait_until("the command to finish", || {
        fs::read_to_string(&out).is_ok_and(|o| !o.is_empty())
    });
    assert_eq!(fs::read_to_string(&out).unwrap(), "ghe.example.com\n");
    assert_eq!(calls().lines().count(), 1);
}

#[test]
fn a_command_terminal_runs_once_and_keeps_its_pane() {
    use chasm_protocol::layout::{LayoutAction as L, LayoutTarget, PlaceResource, Placement};
    use chasm_protocol::{TerminalCommand, layout::Binding};
    let mut fx = Fixture::new();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let owner = fx.worktree_ref();
    let layout = |app: &App| workspace(app, ws).unwrap().layouts[&owner].clone();
    let shell = placed(layout_action(
        &mut app,
        L::Place {
            target: LayoutTarget {
                worktree: owner.clone(),
                base_rev: None,
            },
            resource: PlaceResource::Shell { cwd: None },
            at: Placement::NewTab {
                name: None,
                activate: true,
            },
        },
    ));

    // Quoting and a pipeline reach the shell as written, in the directory
    // asked for, and the shell's status is the run's.
    let sub = fx.worktree.join("sub");
    fs::create_dir(&sub).unwrap();
    let command = r#"pwd > out; printf '%s|%s\n' "a  b" 'c' | tr '|' : >> out; echo "$CHASM_CHANNEL" >> out; exit 7"#;
    let place = Action::Layout(L::Place {
        target: LayoutTarget {
            worktree: owner.clone(),
            base_rev: Some(layout(&app).rev),
        },
        resource: PlaceResource::Command {
            command: command.into(),
            cwd: Some(sub.to_str().unwrap().into()),
            remain_on_exit: true,
            env: Vec::new(),
        },
        at: Placement::NewTab {
            name: Some("job".into()),
            activate: false,
        },
    });
    let id = chasm_client::new_action_id();
    let result = app.act_as(id, place.clone());
    let (window, pane, resource) = match result.clone() {
        ActResult::Done { created, .. } => placed(Ok(created)),
        other => panic!("{other:?}"),
    };
    let terminal = placed_terminal(&resource);
    let row = wait_row(&mut app, ix, terminal, "the command to exit", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert_eq!(
        row.lifecycle,
        TerminalLifecycle::Exited {
            status: Some(7),
            signal: None
        }
    );
    assert_eq!(row.kind, TerminalKind::Shell);
    assert_eq!(
        row.command,
        Some(TerminalCommand {
            command: command.into(),
            name: Some("job".into()),
        })
    );
    assert_eq!(
        fs::read_to_string(sub.join("out")).unwrap(),
        format!(
            "{}\na  b:c\n{}\n",
            sub.display(),
            fx.live.env.paths.channel.as_str()
        )
    );
    let dir = chasm_run::run_dir(&fx.live.env.paths, &terminal.to_string(), "1");
    let intent: Intent = serde_json::from_slice(&fs::read(dir.join(INTENT)).unwrap()).unwrap();
    assert_eq!(intent.argv, ["/bin/sh", "-c", command]);

    // Its tab went to the end, named, without being selected, and, made
    // to remain, keeps its pane once the command is over.
    let l = layout(&app);
    assert_eq!(l.active, Some(shell.0));
    assert_eq!(
        l.windows.last().map(|w| (w.id, w.name.as_deref())),
        Some((window, Some("job")))
    );
    assert_eq!(
        l.windows.last().unwrap().root.binding(pane),
        Some(&Binding::Terminal { terminal })
    );

    // A replay, even after a restart, names the same terminal and runs
    // nothing again.
    fx.live.kill9();
    fx.live.start();
    let mut app = fx.app();
    assert_eq!(app.act_as(id, place), result);
    assert_eq!(count(&fx, "terminals"), 2);
    assert!(fx.run(terminal, "2").is_none());
    assert_eq!(
        fs::read_to_string(sub.join("out")).unwrap().lines().count(),
        3
    );

    // Reopening its ended pane starts an interactive shell, never the
    // command again.
    let ix = app.subscribe(Topic::Index {});
    assert!(matches!(
        app.act(reopen(terminal, 1, false)),
        ActResult::Done { .. }
    ));
    fx.child_pid(terminal, "2");
    let dir = chasm_run::run_dir(&fx.live.env.paths, &terminal.to_string(), "2");
    let intent: Intent = serde_json::from_slice(&fs::read(dir.join(INTENT)).unwrap()).unwrap();
    assert_eq!(intent.argv, ["/bin/sh", "-l"]);
    let row = wait_row(&mut app, ix, terminal, "the reopened shell", |t| {
        t.run == RunSeq(2)
    });
    assert_eq!(row.command, None);
    assert_eq!(
        fs::read_to_string(sub.join("out")).unwrap().lines().count(),
        3
    );

    // Ctrl-C ends a running command, which owns the terminal's foreground.
    let ix = app.subscribe(Topic::Index {});
    let ws = app.subscribe(Topic::Workspace {});
    app.wait("the Workspace snapshot", |app| workspace(app, ws).is_some());
    let place = L::Place {
        target: LayoutTarget {
            worktree: owner.clone(),
            base_rev: Some(workspace(&app, ws).unwrap().layouts[&owner].rev),
        },
        resource: PlaceResource::Command {
            command: "echo started; sleep 60 | cat; echo not reached".into(),
            cwd: None,
            remain_on_exit: true,
            env: Vec::new(),
        },
        at: Placement::NewTab {
            name: None,
            activate: false,
        },
    };
    let (_, _, resource) = placed(layout_action(&mut app, place));
    let sleeper = placed_terminal(&resource);
    fx.child_pid(sleeper, "1");
    let mut viewer = fx.viewer(sleeper, "1");
    viewer.wait_row("started");
    let ctrl_c = Request::Input(InputEvent::Paste("\x03".into()));
    viewer.send(&ctrl_c);
    let row = wait_row(&mut app, ix, sleeper, "the interrupted command", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert!(
        matches!(
            row.lifecycle,
            TerminalLifecycle::Exited {
                signal: Some(libc::SIGINT),
                ..
            } | TerminalLifecycle::Exited {
                status: Some(130),
                ..
            }
        ),
        "{row:?}"
    );
    assert_eq!(row.command.map(|c| c.name), Some(None));
}

#[test]
fn command_targets_resolve_and_agents_learn_theirs() {
    let fx = Fixture::new();
    let sub = fx.worktree.join("sub");
    fs::create_dir(&sub).unwrap();
    let root = fx.worktree.with_file_name("repo");
    let resolve = |worktree: Option<&Path>, caller: &Path, launch: Option<&Path>| {
        let request = Ctl::ResolveTarget {
            worktree: worktree.map(Path::to_owned),
            caller: caller.to_owned(),
            launch: launch.map(Path::to_owned),
        };
        match fx.live.ctl(request) {
            Response::TargetResolved {
                worktree,
                cwd,
                layout_rev,
            } => {
                assert_eq!(layout_rev, None);
                Ok((worktree.path, cwd))
            }
            Response::Error(e) => Err(e),
            other => panic!("{other:?}"),
        }
    };
    let s = |p: &Path| p.to_str().unwrap().to_owned();
    // The deepest worktree holding the directory, which it starts in.
    assert_eq!(
        resolve(None, &sub, None),
        Ok((s(&fx.worktree), Some(s(&sub))))
    );
    // Another worktree asked for starts at its root, or in a directory of
    // its own.
    assert_eq!(resolve(Some(&root), &sub, None), Ok((s(&root), None)));
    assert_eq!(
        resolve(Some(&root), Path::new("/"), Some(&root)),
        Ok((s(&root), Some(s(&root))))
    );
    // A directory to start in never picks the worktree.
    let e = resolve(None, &sub, Some(&root)).unwrap_err();
    assert!(e.contains("is not in the worktree"), "{e}");
    let e = resolve(None, Path::new("/"), Some(&sub)).unwrap_err();
    assert!(e.contains("no registered worktree holds"), "{e}");
    let e = resolve(Some(&sub), &sub, None).unwrap_err();
    assert!(e.contains("is not a registered worktree"), "{e}");
    let e = resolve(None, &sub, Some(&sub.join("gone"))).unwrap_err();
    assert!(e.contains("is not a directory"), "{e}");
    let e = resolve(Some(Path::new("wt")), &sub, None).unwrap_err();
    assert!(e.contains("is not an absolute path"), "{e}");

    // An agent run gets the channel and the worktree of its directory.
    let (session, run) = match fx.live.ctl(Ctl::SessionNew {
        cwd: sub.clone(),
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) {
        Response::SessionStarted {
            session_id, run_id, ..
        } => (session_id, run_id),
        other => panic!("{other:?}"),
    };
    let dir = chasm_run::run_dir(&fx.live.env.paths, &session, &run);
    let intent: Intent = serde_json::from_slice(&fs::read(dir.join(INTENT)).unwrap()).unwrap();
    assert_eq!(
        intent.env.get("CHASM_CHANNEL").map(String::as_str),
        Some(fx.live.env.paths.channel.as_str())
    );
    assert_eq!(intent.env.get("CHASM_WORKTREE"), Some(&s(&fx.worktree)));
}

/// Which worktree chasmd finds for a command run in `caller`, or `worktree`
/// if it asks for one.
fn target_in(fx: &Fixture, worktree: Option<&Path>, caller: &Path) -> Result<PathBuf, String> {
    let request = Ctl::ResolveTarget {
        worktree: worktree.map(Path::to_owned),
        caller: caller.to_owned(),
        launch: None,
    };
    match fx.live.ctl(request) {
        Response::TargetResolved { worktree, .. } => Ok(worktree.path.into()),
        Response::Error(e) => Err(e),
        other => panic!("{other:?}"),
    }
}

/// Registers a new repository at `root` with a linked worktree at `linked`.
fn add_project(fx: &Fixture, root: &Path, linked: &Path) {
    fs::create_dir(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    let commit = "-c user.name=t -c user.email=t@t commit -q --allow-empty -m init";
    git(root, &commit.split(' ').collect::<Vec<_>>());
    let linked = linked.to_str().unwrap();
    git(root, &["worktree", "add", "-q", "-b", "linked", linked]);
    let added = fx.live.ctl(Ctl::ProjectAdd {
        path: root.to_owned(),
        name: None,
    });
    assert!(matches!(added, Response::ProjectAdded { .. }), "{added:?}");
}

/// Leaves the `.git` directory in place, but not one git accepts.
fn damage(root: &Path) {
    for part in ["HEAD", "refs", "objects", "worktrees"] {
        let part = root.join(".git").join(part);
        let _ = fs::remove_file(&part).or_else(|_| fs::remove_dir_all(&part));
    }
}

#[test]
fn a_damaged_project_only_hinders_targets_that_may_be_its_own() {
    let fx = Fixture::new();
    let beside = fx.worktree.with_file_name("damaged");
    let linked = fx.worktree.with_file_name("damaged-wt");
    add_project(&fx, &beside, &linked);
    fs::create_dir(beside.join("sub")).unwrap();
    fs::create_dir(linked.join("sub")).unwrap();
    // A healthy project inside the damaged one.
    let within = beside.join("within");
    add_project(&fx, &within, &fx.worktree.with_file_name("within-wt"));
    damage(&beside);

    let healthy = &fx.worktree;
    assert_eq!(target_in(&fx, None, healthy), Ok(healthy.clone()));
    assert_eq!(target_in(&fx, None, &within), Ok(within.clone()));
    // A worktree asked for by path is found from anywhere.
    assert_eq!(target_in(&fx, Some(healthy), &beside), Ok(healthy.clone()));

    let why = format!("cannot list the worktrees of {}: ", beside.display());
    for dir in [&beside, &beside.join("sub"), &linked, &linked.join("sub")] {
        let e = target_in(&fx, None, dir).unwrap_err();
        assert!(e.starts_with(&why), "{}: {e}", dir.display());
        let e = target_in(&fx, Some(dir), healthy).unwrap_err();
        assert!(e.starts_with(&why), "{}: {e}", dir.display());
    }
    let e = target_in(&fx, None, Path::new("/")).unwrap_err();
    assert!(e.contains("no registered worktree holds"), "{e}");
    let e = target_in(&fx, Some(Path::new("/")), healthy).unwrap_err();
    assert!(e.contains("is not a registered worktree"), "{e}");
}

#[test]
fn a_damaged_project_in_a_healthy_ones_folder_is_not_taken_for_it() {
    let fx = Fixture::new();
    let nested = fx.worktree.join("nested");
    let linked = fx.worktree.join("nested-wt");
    add_project(&fx, &nested, &linked);
    let sub = fx.worktree.join("sub");
    fs::create_dir(&sub).unwrap();
    assert_eq!(target_in(&fx, None, &nested), Ok(nested.clone()));
    damage(&nested);

    for dir in [&fx.worktree, &sub] {
        assert_eq!(target_in(&fx, None, dir), Ok(fx.worktree.clone()));
    }
    let why = format!("cannot list the worktrees of {}: ", nested.display());
    for dir in [&nested, &linked] {
        let e = target_in(&fx, None, dir).unwrap_err();
        assert!(e.starts_with(&why), "{}: {e}", dir.display());
    }
}

#[test]
fn a_project_whose_repository_is_gone_holds_nothing() {
    let fx = Fixture::new();
    let beside = fx.worktree.with_file_name("gone");
    add_project(&fx, &beside, &fx.worktree.with_file_name("gone-wt"));
    let nested = fx.worktree.join("gone");
    add_project(&fx, &nested, &fx.worktree.with_file_name("nested-wt"));
    fs::remove_dir_all(&beside).unwrap();
    fs::remove_dir_all(nested.join(".git")).unwrap();

    for dir in [&fx.worktree, &nested] {
        assert_eq!(target_in(&fx, None, dir), Ok(fx.worktree.clone()));
    }
    let e = target_in(&fx, None, &beside).unwrap_err();
    assert!(e.contains("no registered worktree holds"), "{e}");
}

#[test]
fn a_command_popup_runs_with_its_env_outside_the_layout() {
    let fx = Fixture::new();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let owner = fx.worktree_ref();
    let out = fx.worktree.join("result");
    let action = Action::RunPopup {
        worktree: owner.clone(),
        command: r#"printf '%s|%s' "$CHASM_POPUP_TARGET" "$PWD" > out; exit 3"#.into(),
        cwd: fx.worktree.to_str().unwrap().into(),
        env: vec![("CHASM_POPUP_TARGET".into(), "terminal".into())],
        size: None,
    };
    let popup = terminal(&app.act(action));
    let row = wait_row(&mut app, ix, popup, "the command to exit", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert_eq!(row.kind, TerminalKind::CommandPopup);
    assert_eq!(
        row.lifecycle,
        TerminalLifecycle::Exited {
            status: Some(3),
            signal: None
        }
    );
    let _ = out;
    let written = fs::read_to_string(fx.worktree.join("out")).unwrap();
    assert!(written.starts_with("terminal|"), "{written}");
    // It is in no window.
    let layouts = workspace(&app, ws).map(|w| w.layouts).unwrap_or_default();
    assert!(layouts.get(&owner).is_none_or(|l| l.windows.is_empty()));
    // Closing it removes it for good.
    app.act(Action::CloseTerminal { terminal: popup });
}

/// The command's result file is chasmd's, on its machine: private, read by
/// the terminal's ID, and gone once the popup is closed.
#[test]
fn a_command_popups_result_is_read_and_then_removed() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let ix = app.subscribe(Topic::Index {});
    let run = |app: &mut App, command: &str| {
        let popup = terminal(&app.act(Action::RunPopup {
            worktree: fx.worktree_ref(),
            command: command.into(),
            cwd: "~".into(),
            env: Vec::new(),
            size: None,
        }));
        wait_row(app, ix, popup, "the command to exit", |t| {
            matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
        });
        popup
    };
    let file = |popup: TerminalId| {
        chasm_run::run_dir(&fx.live.env.paths, &popup.to_string(), "1").join("popup-output")
    };
    let read = |app: &mut App, terminal| app.fetch(FetchReq::PopupOutput { terminal });

    let picked = run(&mut app, r#"printf 'a b\n' > "$CHASM_POPUP_OUTPUT""#);
    let silent = run(&mut app, "true");
    let mode = fs::metadata(file(picked)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = |text: &str| Ok(FetchBody::PopupOutput { text: text.into() });
    assert_eq!(read(&mut app, picked), text("a b\n"));
    assert_eq!(read(&mut app, silent), text(""));

    app.act(Action::CloseTerminal { terminal: picked });
    wait_until("the result file to go", || !file(picked).exists());
    assert!(file(silent).exists());
}

#[test]
fn a_command_popup_takes_only_chasm_env() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let result = app.act_as(
        chasm_client::new_action_id(),
        Action::RunPopup {
            worktree: fx.worktree_ref(),
            command: "true".into(),
            cwd: fx.worktree.to_str().unwrap().into(),
            env: vec![("PATH".into(), "/x".into())],
            size: None,
        },
    );
    assert!(matches!(result, ActResult::Rejected { .. }), "{result:?}");
}

/// Waits until a run that starts now has lasted longer than a failed start.
fn outlast_start() {
    thread::sleep(QUICK_EXIT + Duration::from_millis(100));
}

/// A shell that exits by itself closes, and its pane goes as closing the
/// pane would: the tab's other pane is selected, and with its last pane
/// the tab goes and another is active.
#[test]
fn a_shell_that_exits_closes_its_pane_and_then_its_tab() {
    use chasm_protocol::layout::{
        Axis, LayoutAction as L, LayoutTarget, PlaceResource, Placement, Side,
    };
    let fx = Fixture::new();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let owner = fx.worktree_ref();
    let layout = |app: &App| workspace(app, ws).unwrap().layouts[&owner].clone();
    let rev = |app: &App| {
        workspace(app, ws)
            .unwrap()
            .layouts
            .get(&owner)
            .map(|l| l.rev)
    };
    let place = |app: &mut App, at| {
        let (window, pane, resource) = placed(layout_action(
            app,
            L::Place {
                target: LayoutTarget {
                    worktree: owner.clone(),
                    base_rev: rev(app),
                },
                resource: PlaceResource::Shell { cwd: None },
                at,
            },
        ));
        (window, pane, placed_terminal(&resource))
    };
    let tab = || Placement::NewTab {
        name: None,
        activate: true,
    };
    let (first, _, _) = place(&mut app, tab());
    let (second, left, t_left) = place(&mut app, tab());
    let (_, right, t_right) = place(
        &mut app,
        Placement::Split {
            window: second,
            pane: left,
            axis: Axis::LeftRight,
            side: Side::After,
        },
    );
    fx.child_pid(t_left, "1");
    fx.child_pid(t_right, "1");
    let mut left_viewer = fx.viewer(t_left, "1");
    let mut right_viewer = fx.viewer(t_right, "1");
    let before = layout(&app);
    assert_eq!(before.active, Some(second));
    assert_eq!(before.window(second).unwrap().selected, right);
    outlast_start();

    // The selected pane's shell exits: as ⌘W would leave it.
    let mut expected = before.clone();
    expected.close_pane(second, right).unwrap();
    right_viewer.type_line("exit");
    app.wait("the exited shell and its pane to go", |app| {
        layout(app).rev > before.rev && terminal_row(app, ix, t_right).is_none()
    });
    let after = layout(&app);
    assert_eq!(
        (&after.windows, after.active),
        (&expected.windows, expected.active)
    );
    assert_eq!(after.window(second).unwrap().selected, left);
    assert!(terminal_row(&app, ix, t_left).is_some());

    // The tab's last pane's shell exits: the tab goes too.
    let mut expected = after.clone();
    expected.close_pane(second, left).unwrap();
    left_viewer.type_line("exit 3");
    app.wait("the exited shell and its tab to go", |app| {
        layout(app).rev > after.rev && terminal_row(app, ix, t_left).is_none()
    });
    let last = layout(&app);
    assert_eq!(
        (&last.windows, last.active),
        (&expected.windows, expected.active)
    );
    assert!(last.window(second).is_none());
    assert_eq!(last.active, Some(first));
    let closed: i64 = fx
        .live
        .env
        .db()
        .query_row(
            "SELECT COUNT(*) FROM terminals WHERE closed_at IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(closed, 2);
}

/// A popup shell that exits closes, even at once when the user ends it;
/// the popup opened next is a new one.
#[test]
fn an_exited_popup_closes() {
    let fx = Fixture::new();
    let mut app = fx.app();
    let ix = app.subscribe(Topic::Index {});
    let popup = Action::EnsurePopup {
        worktree: fx.worktree_ref(),
    };
    let first = terminal(&app.act(popup.clone()));
    fx.child_pid(first, "1");
    let mut viewer = fx.viewer(first, "1");
    viewer.type_line("exit");
    app.wait("the exited popup to leave the Index", |app| {
        index(app, ix).is_some() && terminal_row(app, ix, first).is_none()
    });
    let next = terminal(&app.act(popup));
    assert_ne!(next, first);
    fx.child_pid(next, "1");
}

/// A shell that exits as it starts failed to start, and keeps its pane to
/// say so, as one that couldn't start at all does.
#[test]
fn a_shell_that_exits_as_it_starts_keeps_its_pane() {
    use chasm_protocol::layout::{
        Binding, LayoutAction as L, LayoutTarget, PlaceResource, Placement,
    };
    // An executable the system has run before: macOS checks a new one on
    // its first run, which can take longer than a quick exit.
    let mut fx = Fixture::with_shell(Path::new("/usr/bin/true"));
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let owner = fx.worktree_ref();
    let (window, pane, resource) = placed(layout_action(
        &mut app,
        L::Place {
            target: LayoutTarget {
                worktree: owner.clone(),
                base_rev: None,
            },
            resource: PlaceResource::Shell { cwd: None },
            at: Placement::NewTab {
                name: None,
                activate: true,
            },
        },
    ));
    let terminal = placed_terminal(&resource);
    let row = wait_row(&mut app, ix, terminal, "the shell's exit", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert_eq!(
        row.lifecycle,
        TerminalLifecycle::Exited {
            status: Some(0),
            signal: None
        }
    );
    let l = workspace(&app, ws).unwrap().layouts[&owner].clone();
    assert_eq!(
        l.window(window).unwrap().root.binding(pane),
        Some(&Binding::Terminal { terminal })
    );

    // Not even a restart closes it.
    fx.live.kill9();
    fx.live.start();
    let mut app = fx.app();
    let ix = app.subscribe(Topic::Index {});
    let row = wait_row(&mut app, ix, terminal, "the row after a restart", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert_eq!(row.run, RunSeq(1));
}

/// A command's terminal closes once the command ends, unless it fails as
/// it starts or was made to remain.
#[test]
fn a_command_beside_an_agent_preserves_the_layout_on_exit_or_rejection() {
    use chasm_protocol::layout::{
        Axis, Binding, LayoutAction as L, LayoutTarget, PlaceResource, Placement, Side,
    };
    let fx = Fixture::new();
    let (mut app, ws) = subscribe_workspace(&fx);
    let owner = fx.worktree_ref();
    let layout = |app: &App| workspace(app, ws).unwrap().layouts[&owner].clone();
    let target = |app: &App| LayoutTarget {
        worktree: owner.clone(),
        base_rev: Some(layout(app).rev),
    };
    let session = new_session(&mut app, &fx.worktree);
    let (window, pane) = layout(&app).find(&Binding::Agent { session }).unwrap();
    let sibling = L::Place {
        target: target(&app),
        resource: PlaceResource::Shell { cwd: None },
        at: Placement::Split {
            window,
            pane,
            axis: Axis::TopBottom,
            side: Side::After,
        },
    };
    let (_, selected, _) = placed(layout_action(&mut app, sibling));
    let zoom = L::SetZoom {
        target: target(&app),
        window,
        zoomed: true,
    };
    layout_action(&mut app, zoom).unwrap();
    let other = new_session(&mut app, &fx.worktree);
    let select = L::SelectTab {
        target: target(&app),
        window: layout(&app)
            .find(&Binding::Agent { session: other })
            .unwrap()
            .0,
    };
    layout_action(&mut app, select).unwrap();
    let before = layout(&app);
    assert_ne!(before.active, Some(window));
    let split = |target, cwd, name| L::Place {
        target,
        resource: PlaceResource::Command {
            command: "true".into(),
            cwd,
            remain_on_exit: false,
            env: Vec::new(),
        },
        at: Placement::BesideAgent {
            session,
            axis: Axis::LeftRight,
            side: Side::Before,
            name,
        },
    };
    let missing_dir = split(
        target(&app),
        Some(fx.worktree.join("gone").display().to_string()),
        None,
    );
    assert_eq!(
        layout_action(&mut app, missing_dir),
        Err(Rejection::NotFound {})
    );
    let long_name = "x".repeat(chasm_protocol::layout::MAX_NAME + 1);
    let invalid = split(target(&app), None, Some(long_name));
    assert_eq!(
        layout_action(&mut app, invalid),
        Err(Rejection::LayoutLimit {})
    );
    assert_eq!(layout(&app), before);
    let action = split(target(&app), None, None);
    let (id, added, resource) = placed(layout_action(&mut app, action.clone()));
    assert_eq!(id, window);
    let after = layout(&app);
    assert_eq!(after.active, before.active);
    assert_eq!(after.previous, before.previous);
    let tab = after.window(window).unwrap();
    assert_eq!(tab.selected, selected);
    assert!(tab.zoomed);
    assert_eq!(
        tab.root
            .leaves()
            .iter()
            .map(|(p, _)| *p)
            .collect::<Vec<_>>(),
        [added, pane, selected]
    );
    assert_eq!(
        tab.root.binding(added),
        Some(&Binding::Terminal {
            terminal: placed_terminal(&resource)
        })
    );
    app.wait("only the command pane to close", |app| {
        layout(app).windows == before.windows
    });

    let close = L::ClosePane {
        target: target(&app),
        window,
        pane,
    };
    layout_action(&mut app, close).unwrap();
    let closed = layout(&app);
    let counts = || (count(&fx, "terminals"), count(&fx, "terminal_runs"));
    let prior = counts();
    assert!(matches!(
        layout_action(&mut app, action),
        Err(Rejection::LayoutConflict { .. })
    ));
    let retry = split(target(&app), None, None);
    assert_eq!(layout_action(&mut app, retry), Err(Rejection::NotFound {}));
    assert_eq!(counts(), prior);
    assert_eq!(layout(&app), closed);
}

#[test]
fn a_command_closes_unless_it_fails_as_it_starts_or_remains() {
    use chasm_protocol::layout::{LayoutAction as L, LayoutTarget, PlaceResource, Placement};
    let fx = Fixture::new();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    let owner = fx.worktree_ref();
    let rev = |app: &App| {
        workspace(app, ws)
            .unwrap()
            .layouts
            .get(&owner)
            .map(|l| l.rev)
    };
    let run = |app: &mut App, command: &str, remain_on_exit: bool| {
        let (window, _, resource) = placed(layout_action(
            app,
            L::Place {
                target: LayoutTarget {
                    worktree: owner.clone(),
                    base_rev: rev(app),
                },
                resource: PlaceResource::Command {
                    command: command.into(),
                    cwd: None,
                    remain_on_exit,
                    env: Vec::new(),
                },
                at: Placement::NewTab {
                    name: None,
                    activate: false,
                },
            },
        ));
        (window, placed_terminal(&resource))
    };
    let tab = |app: &App, window| {
        workspace(app, ws)
            .unwrap()
            .layouts
            .get(&owner)
            .is_some_and(|l| l.window(window).is_some())
    };

    // Done at once, and well: it closes, with its tab.
    let (done_tab, done) = run(&mut app, "true", false);
    app.wait("the finished command's tab to go", |app| {
        !tab(app, done_tab) && terminal_row(app, ix, done).is_none()
    });

    // Failed at once: it stays, showing why.
    let (failed_tab, failed) = run(&mut app, "exit 3", false);
    let row = wait_row(&mut app, ix, failed, "the failed command", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert_eq!(
        row.lifecycle,
        TerminalLifecycle::Exited {
            status: Some(3),
            signal: None
        }
    );
    assert!(tab(&app, failed_tab));

    // Failed after it ran a while: it closes.
    let (late_tab, late) = run(
        &mut app,
        &format!("sleep {}; exit 3", QUICK_EXIT.as_secs() + 1),
        false,
    );
    app.wait("the late failure's tab to go", |app| {
        !tab(app, late_tab) && terminal_row(app, ix, late).is_none()
    });

    // Made to remain: it stays once done.
    let (kept_tab, kept) = run(&mut app, "true", true);
    wait_row(&mut app, ix, kept, "the kept command's exit", |t| {
        matches!(t.lifecycle, TerminalLifecycle::Exited { .. })
    });
    assert!(tab(&app, kept_tab));
}

/// A shell that exits while chasmd is down is closed when chasmd starts,
/// never shown as exited.
#[test]
fn a_shell_that_exits_while_chasmd_is_down_is_closed_on_start() {
    use chasm_protocol::layout::{LayoutAction as L, LayoutTarget, PlaceResource, Placement};
    let mut fx = Fixture::new();
    let (mut app, _) = subscribe_workspace(&fx);
    let owner = fx.worktree_ref();
    let (window, _, resource) = placed(layout_action(
        &mut app,
        L::Place {
            target: LayoutTarget {
                worktree: owner.clone(),
                base_rev: None,
            },
            resource: PlaceResource::Shell { cwd: None },
            at: Placement::NewTab {
                name: None,
                activate: true,
            },
        },
    ));
    let terminal = placed_terminal(&resource);
    fx.child_pid(terminal, "1");
    let mut viewer = fx.viewer(terminal, "1");
    outlast_start();
    fx.live.kill9();
    viewer.type_line("exit");
    let dir = chasm_run::run_dir(&fx.live.env.paths, &terminal.to_string(), "1");
    wait_until("the shim to record the exit", || {
        session_dir::read_json::<ExitInfo>(&dir, EXIT)
            .ok()
            .flatten()
            .is_some()
    });
    drop(viewer);

    fx.live.start();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    app.wait("the exited shell's tab to go", |app| {
        workspace(app, ws)
            .unwrap()
            .layouts
            .get(&owner)
            .is_none_or(|l| l.window(window).is_none())
    });
    app.wait("the Index snapshot", |app| index(app, ix).is_some());
    assert!(terminal_row(&app, ix, terminal).is_none());
}

#[test]
fn an_untouched_blank_tab_leaves_no_trace() {
    use chasm_protocol::layout::{
        Binding, LayoutAction as L, LayoutTarget, PlaceResource, Placement,
    };
    let mut fx = Fixture::new();
    let owner = fx.worktree_ref();
    let (mut app, ws) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, ix).is_some());
    let target = || LayoutTarget {
        worktree: owner.clone(),
        base_rev: None,
    };
    let blank_tab = |app: &mut App| {
        let (window, pane, resource) = placed(layout_action(
            app,
            L::Place {
                target: target(),
                resource: PlaceResource::Agent {
                    cwd: None,
                    harness: chasm_model::Harness::Claude,
                    ask_approvals: false,
                    last_picked: false,
                },
                at: Placement::NewTab {
                    name: None,
                    activate: true,
                },
            },
        ));
        let chasm_protocol::layout::Placed::Agent { session } = resource else {
            panic!("{resource:?}")
        };
        assert!(app.summary(ix, session).is_some());
        (window, pane, session)
    };
    let close = |app: &mut App, window| {
        let base = workspace(app, ws).and_then(|w| w.layouts.get(&owner).map(|l| l.rev));
        layout_action(
            app,
            L::CloseTab {
                target: LayoutTarget {
                    worktree: owner.clone(),
                    base_rev: base,
                },
                window,
            },
        )
        .unwrap();
    };
    let window_of = |app: &App, session| {
        let layout = workspace(app, ws).and_then(|w| w.layouts.get(&owner).cloned())?;
        layout.find(&Binding::Agent { session }).map(|(w, _)| w)
    };
    let stored = |fx: &Fixture, session: chasm_model::SessionId| {
        let n: i64 = fx
            .live
            .env
            .db()
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE session_id = ?1",
                [session.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        n == 1
    };
    let dir = |fx: &Fixture, session: chasm_model::SessionId| {
        (fx.live.env.paths.data_dir.join("sessions")).join(session.to_string())
    };

    // Opened and closed: by the close's Ack its row, its directory and
    // its Index row are gone, and nothing is archived.
    let (window, _, opened) = blank_tab(&mut app);
    assert!(dir(&fx, opened).is_dir());
    close(&mut app, window);
    assert!(app.summary(ix, opened).is_none());
    assert!(!stored(&fx, opened));
    assert!(!dir(&fx, opened).exists());
    assert_eq!(count(&fx, "dispositions"), 0);
    assert_eq!(window_of(&app, opened), None);
    // Its draft is gone too: writing one is refused.
    let late = app.act(Action::SetDraft {
        attachments: Vec::new(),
        session: opened,
        text: "late".into(),
        base_rev: chasm_protocol::DraftRev(0),
    });
    assert!(matches!(late, ActResult::Rejected { .. }), "{late:?}");

    // A draft keeps it, in no pane; whitespace alone doesn't.
    let (window, _, drafted) = blank_tab(&mut app);
    let saved = app.act(Action::SetDraft {
        attachments: Vec::new(),
        session: drafted,
        text: "keep me".into(),
        base_rev: chasm_protocol::DraftRev(0),
    });
    assert!(matches!(saved, ActResult::Done { .. }), "{saved:?}");
    close(&mut app, window);
    assert!(app.summary(ix, drafted).is_some());
    assert!(stored(&fx, drafted));
    let (window, _, spaces) = blank_tab(&mut app);
    let saved = app.act(Action::SetDraft {
        attachments: Vec::new(),
        session: spaces,
        text: " \n ".into(),
        base_rev: chasm_protocol::DraftRev(0),
    });
    assert!(matches!(saved, ActResult::Done { .. }), "{saved:?}");
    close(&mut app, window);
    assert!(app.summary(ix, spaces).is_none());
    // So does a stashed draft, with the composer empty.
    let (window, _, stashed) = blank_tab(&mut app);
    let saved = app.act(Action::StashDraft {
        attachments: Vec::new(),
        session: stashed,
        text: "for later".into(),
        consumes_draft_rev: None,
    });
    assert!(matches!(saved, ActResult::Done { .. }), "{saved:?}");
    close(&mut app, window);
    assert!(app.summary(ix, stashed).is_some());
    assert!(stored(&fx, stashed));

    // A session `chasm agent new` makes (`NewSession`) is kept, though its
    // tab closes before it was sent anything.
    let asked = new_session(&mut app, &fx.worktree);
    app.wait("its tab", |app| window_of(app, asked).is_some());
    let window = window_of(&app, asked).unwrap();
    close(&mut app, window);
    assert!(app.summary(ix, asked).is_some());
    assert!(stored(&fx, asked));

    // Archiving an untouched blank tab discards it instead: nothing to undo,
    // nothing in Archived.
    let (_, _, archived) = blank_tab(&mut app);
    let result = app.act(Action::Archive {
        session: archived,
        force: false,
    });
    assert!(
        matches!(
            result,
            ActResult::Done {
                created: Some(Created::Discarded {}),
                ..
            }
        ),
        "{result:?}"
    );
    assert!(app.summary(ix, archived).is_none());
    assert_eq!(window_of(&app, archived), None);
    assert_eq!(count(&fx, "dispositions"), 0);

    // `DiscardUntouched`, as the app's window closes: the untouched blank
    // tab and its pane go; the drafted one and the asked-for one stay.
    let (_, _, open) = blank_tab(&mut app);
    let kept = app.act(Action::DiscardUntouched {});
    assert!(matches!(kept, ActResult::Done { .. }), "{kept:?}");
    assert!(app.summary(ix, open).is_none());
    assert_eq!(window_of(&app, open), None);
    assert!(stored(&fx, drafted) && stored(&fx, asked));

    // Leftovers from before: sessions with no record of how they were
    // made count as blank tabs. On start the untouched ones no pane shows
    // or that are archived go; a shown one, a drafted one and one that was
    // sent a prompt stay.
    let (_, _, shown) = blank_tab(&mut app);
    let archived = new_session(&mut app, &fx.worktree);
    let result = app.act(Action::Archive {
        session: archived,
        force: false,
    });
    assert!(
        matches!(result, ActResult::Done { created: None, .. }),
        "{result:?}"
    );
    let prompted = new_session(&mut app, &fx.worktree);
    let sent = app.act(Action::Send {
        session: prompted,
        text: "hi".into(),
        attachments: Vec::new(),
        mode: chasm_protocol::SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    drop(app);
    fx.live.kill9();
    fx.live
        .env
        .db()
        .execute("UPDATE sessions SET discardable = 1", [])
        .unwrap();
    fx.live.start();
    let (mut app, _) = subscribe_workspace(&fx);
    let ix = app.subscribe(Topic::Index {});
    app.wait("the Index snapshot", |app| index(app, ix).is_some());
    assert!(!stored(&fx, asked), "an untouched session in no pane");
    assert!(!stored(&fx, archived), "an untouched archived session");
    assert!(!dir(&fx, asked).exists());
    for kept in [shown, drafted, prompted] {
        assert!(stored(&fx, kept), "{kept}");
        assert!(app.summary(ix, kept).is_some(), "{kept}");
    }
    assert!(app.summary(ix, asked).is_none());
    assert!(app.summary(ix, archived).is_none());
}

#[test]
fn pane_replacement_checks_the_session_and_replays_the_same_chat() {
    use chasm_protocol::layout::{LayoutAction, PlaceResource, Placement};
    use chasm_protocol::pane::Token;
    let fx = Fixture::new();
    let worktree = fx.worktree_ref();
    let terminal = terminal(&fx.app().act(Action::CreateShell {
        worktree: worktree.clone(),
    }));
    let sid = fx.child_pid(terminal, "1") as u32;
    let dir = chasm_run::run_dir(&fx.live.env.paths, &terminal.to_string(), "1");
    let child = session_dir::read_json::<ChildInfo>(&dir, CHILD)
        .unwrap()
        .unwrap();
    let caller = |sid| {
        fx.live.ctl(Ctl::CallingShell {
            token: Token(child.run_token.clone()),
            sid,
        })
    };
    assert!(matches!(caller(sid + 1), Response::Error(_)));
    let Response::CallingShell { shell, target } = caller(sid) else {
        panic!("no caller")
    };
    let replace = Action::Layout(LayoutAction::Place {
        target,
        resource: PlaceResource::Agent {
            cwd: None,
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
            last_picked: false,
        },
        at: Placement::Replace {
            shell,
            auto_harness: true,
        },
    });
    let lost = chasm_client::new_action_id();
    act_and_hang_up(&fx, lost, replace.clone());
    let mut app = fx.app();
    let result = app.act_as(lost, replace.clone());
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
    assert_eq!(app.act_as(lost, replace), result);
    assert_eq!(count(&fx, "sessions"), 1);
    assert_eq!(fx.child_pid(terminal, "1") as u32, sid);
    let Response::Panes(read) = fx.live.ctl(Ctl::Panes { worktree }) else {
        panic!("no layout")
    };
    assert_eq!(read.layout.windows.len(), 2);
}

#[test]
fn a_pane_opens_for_the_preferred_harness_when_none_are_ready() {
    use chasm_protocol::layout::{LayoutAction, LayoutTarget, PlaceResource, Placement};
    let fx = Fixture::with_chasmd_vars(
        "",
        &[
            ("CHASM_CLAUDE_BIN", "/missing/claude"),
            ("CHASM_CODEX_BIN", "/missing/codex"),
            ("CHASM_PI_BIN", "/missing/pi"),
            ("CHASM_AGY_BIN", "/missing/agy"),
            ("CHASM_OPENCODE_BIN", "/missing/opencode"),
        ],
    );
    fx.live
        .env
        .db()
        .execute(
            "UPDATE projects SET last_harness='codex' WHERE project_id=?1",
            [&fx.project.0],
        )
        .unwrap();
    let result = fx.app().act(Action::Layout(LayoutAction::Place {
        target: LayoutTarget {
            worktree: fx.worktree_ref(),
            base_rev: None,
        },
        resource: PlaceResource::Agent {
            cwd: None,
            harness: chasm_model::Harness::Claude,
            ask_approvals: false,
            last_picked: false,
        },
        at: Placement::Pane {
            beside: None,
            name: None,
            focus: None,
            auto_harness: true,
        },
    }));
    let Some(Created::Placed { resource, .. }) = (match &result {
        ActResult::Done { created, .. } => created.clone(),
        _ => None,
    }) else {
        panic!("{result:?}")
    };
    let chasm_protocol::layout::Placed::Agent { session } = resource else {
        panic!("{resource:?}")
    };
    // The blank chat names the harness it would run, and shows how to
    // set it up; only its first prompt is refused.
    let harness: String = fx
        .live
        .env
        .db()
        .query_row(
            "SELECT harness FROM sessions WHERE session_id=?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(harness, "codex");
    let sent = fx.app().act(Action::Send {
        session,
        text: "hi".into(),
        attachments: Vec::new(),
        mode: chasm_protocol::SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    let ActResult::Rejected {
        reason: Rejection::HarnessUnavailable { harness, reason },
    } = sent
    else {
        panic!("{sent:?}")
    };
    assert_eq!(harness, chasm_model::Harness::Codex);
    assert!(reason.starts_with("codex is not installed"), "{reason}");
}

/// A harness asked for that can't run is refused while another can: the
/// blank chat's setup note is only for when none can.
#[test]
fn a_pane_for_a_missing_harness_is_refused_while_another_can_run() {
    use chasm_protocol::layout::{LayoutAction, LayoutTarget, PlaceResource, Placement};
    let fx = Fixture::with_chasmd_vars("", &[("CHASM_CODEX_BIN", "/missing/codex")]);
    let result = fx.app().act(Action::Layout(LayoutAction::Place {
        target: LayoutTarget {
            worktree: fx.worktree_ref(),
            base_rev: None,
        },
        resource: PlaceResource::Agent {
            cwd: None,
            harness: chasm_model::Harness::Codex,
            ask_approvals: false,
            last_picked: false,
        },
        at: Placement::NewTab {
            name: None,
            activate: true,
        },
    }));
    assert!(
        matches!(
            result,
            ActResult::Rejected {
                reason: Rejection::HarnessUnavailable {
                    harness: chasm_model::Harness::Codex,
                    ..
                }
            }
        ),
        "{result:?}"
    );
    assert_eq!(count(&fx, "sessions"), 0);
}

#[test]
fn pane_reads_refuse_a_missing_run_record() {
    let fx = Fixture::new();
    let worktree = fx.worktree_ref();
    let shell = terminal(&fx.app().act(Action::CreateShell {
        worktree: worktree.clone(),
    }));
    fx.child_pid(shell, "1");
    assert_eq!(
        fx.live
            .env
            .db()
            .execute(
                "DELETE FROM terminal_runs WHERE terminal_id=?1",
                [shell.to_string()]
            )
            .unwrap(),
        1
    );
    let response = fx.live.ctl(Ctl::Panes { worktree });
    assert!(matches!(response, Response::Error(_)), "{response:?}");
}

#[test]
fn pane_receipts_survive_a_lost_reply_and_reject_stale_focus() {
    use chasm_protocol::layout::{LayoutAction, LayoutTarget, PaneEdit, PlaceResource, Placement};
    let mut fx = Fixture::new();
    let read = |fx: &Fixture| match fx.live.ctl(Ctl::Panes {
        worktree: fx.worktree_ref(),
    }) {
        Response::Panes(s) => s,
        other => panic!("{other:?}"),
    };
    let before = read(&fx);
    let place = Action::Layout(LayoutAction::Place {
        target: LayoutTarget {
            worktree: fx.worktree_ref(),
            base_rev: None,
        },
        resource: PlaceResource::Shell { cwd: None },
        at: Placement::Pane {
            beside: None,
            name: Some("scratch".into()),
            focus: None,
            auto_harness: false,
        },
    });
    let lost = chasm_client::new_action_id();
    act_and_hang_up(&fx, lost, place.clone());
    let result = fx.app().act_as(lost, place.clone());
    let ActResult::Done {
        created:
            Some(Created::Placed {
                pane,
                row: Some(ref row),
                ..
            }),
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    let terminal = row.terminal.as_ref().unwrap().terminal;
    let pid = fx.child_pid(terminal, "1");
    assert_eq!(row.name.as_deref(), Some("scratch"));
    assert_eq!(
        row.terminal.as_ref().unwrap().lifecycle,
        TerminalLifecycle::Starting {}
    );
    let target = LayoutTarget {
        worktree: fx.worktree_ref(),
        base_rev: Some(read(&fx).layout.rev),
    };
    let focus = Action::Layout(LayoutAction::Pane {
        target,
        pane,
        edit: PaneEdit::Focus {
            expected: before.focus,
            zoom: false,
        },
    });
    assert!(matches!(
        fx.app().act(focus.clone()),
        ActResult::Done { .. }
    ));
    assert!(matches!(
        fx.app().act(focus),
        ActResult::Rejected {
            reason: Rejection::LayoutConflict { .. }
        }
    ));
    fx.live.kill9();
    fx.live.start();
    assert_eq!(fx.app().act_as(lost, place), result);
    assert_eq!(fx.child_pid(terminal, "1"), pid);
    let stored = read(&fx);
    assert_eq!(stored.layout.windows.len(), 1);
    assert_eq!(
        stored.layout.windows[0].root.pane_name(pane),
        Some("scratch")
    );

    let alias = fx.worktree.with_file_name("alias");
    std::os::unix::fs::symlink(&fx.worktree, &alias).unwrap();
    let mut worktree = fx.worktree_ref();
    worktree.path = alias.to_str().unwrap().into();
    let renamed = fx.app().act(Action::Layout(LayoutAction::Pane {
        target: LayoutTarget {
            worktree,
            base_rev: Some(stored.layout.rev),
        },
        pane,
        edit: PaneEdit::Rename {
            name: Some("renamed".into()),
        },
    }));
    assert!(matches!(renamed, ActResult::Done { .. }), "{renamed:?}");
    assert_eq!(
        read(&fx).layout.windows[0].root.pane_name(pane),
        Some("renamed")
    );
}
