use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;

use chasm_catalog::Tools;

use super::*;
use crate::testing::{commit, git, head, repo, tools, write};

const ASK: Ask = Ask {
    limit: Duration::from_secs(60),
    fresh: Duration::ZERO,
    rest: Duration::ZERO,
};

/// A repository whose `main` tracks that of a bare one it calls `origin`,
/// and a clone that gives `origin` commits behind its back.
struct Remote {
    here: tempfile::TempDir,
    bare: tempfile::TempDir,
    other: tempfile::TempDir,
    tools: Tools,
}

impl Remote {
    fn new() -> Self {
        let bare = tempfile::tempdir().unwrap();
        git(bare.path(), &["init", "-q", "--bare", "-b", "main"]);
        let here = repo(&[("a.txt", "a\n")]);
        let url = bare.path().to_str().unwrap();
        git(here.path(), &["remote", "add", "origin", url]);
        git(here.path(), &["push", "-q", "-u", "origin", "main"]);
        let other = tempfile::tempdir().unwrap();
        git(other.path(), &["clone", "-q", url, "."]);
        Self {
            here,
            bare,
            other,
            tools: tools(),
        }
    }

    /// The remote's new tip.
    fn push(&self) -> String {
        let dir = self.other.path();
        write(dir, "a.txt", format!("{}\n", head(dir)));
        commit(dir, "newer");
        git(dir, &["push", "-q"]);
        head(dir)
    }

    fn copy(&self) -> String {
        let out = git(self.here.path(), &["rev-parse", "refs/remotes/origin/main"]);
        out.trim().to_owned()
    }

    /// Asks for `main`; the lines printed too.
    fn ask(&self, ask: Ask) -> (Vec<String>, Result<(), StepError>) {
        self.ask_until(ask, &AtomicBool::new(false))
    }

    fn ask_until(&self, ask: Ask, stop: &AtomicBool) -> (Vec<String>, Result<(), StepError>) {
        let mut lines = Vec::new();
        let mut ctx = StepCtx {
            tools: &self.tools,
            timeout: Duration::from_secs(60),
            stop,
            on_line: &mut |l| lines.push(l.to_owned()),
            on_progress: &mut |_| {},
            on_spawn: &mut |_| {},
        };
        let of = Tracked {
            remote: "origin".into(),
            branch: "main".into(),
            reference: "refs/remotes/origin/main".into(),
        };
        let dir = self.here.path();
        let result = refresh(&dir.join(".git"), dir, &of, ask, &mut ctx);
        (lines, result)
    }

    /// Has git reach `origin` through `script`, which logs each call.
    fn through(&mut self, script: &str) -> PathBuf {
        let calls = self.other.path().join(".git/calls");
        let ssh = self.other.path().join(".git/ssh");
        let text = format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\n{script}\n",
            calls.display()
        );
        std::fs::write(&ssh, text).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let url = format!("ssh://host{}", self.bare.path().display());
        git(self.here.path(), &["remote", "set-url", "origin", &url]);
        let ssh = format!("'{}'", ssh.display());
        self.tools.env.push(("GIT_SSH_COMMAND".into(), ssh.into()));
        calls
    }
}

fn calls(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |s| s.lines().count())
}

/// Serves the repository the last argument of ssh names.
const SERVE: &str = r#"for last; do :; done; eval "$last""#;

#[test]
fn the_remotes_copy_is_fetched_and_nothing_else_is_touched() {
    let remote = Remote::new();
    let was = head(remote.here.path());
    let tip = remote.push();
    git(remote.other.path(), &["tag", "v1"]);
    git(remote.other.path(), &["push", "-q", "origin", "v1"]);
    remote.ask(ASK).1.unwrap();
    assert_eq!(remote.copy(), tip);
    assert_eq!(head(remote.here.path()), was);
    assert_eq!(git(remote.here.path(), &["tag"]), "");
    assert!(!remote.here.path().join(".git/FETCH_HEAD").exists());
}

#[test]
fn a_fetch_just_before_counts() {
    let remote = Remote::new();
    remote.ask(ASK).1.unwrap();
    let was = remote.copy();
    let tip = remote.push();
    let recent = Ask {
        fresh: Duration::from_secs(600),
        ..ASK
    };
    let (lines, result) = remote.ask(recent);
    result.unwrap();
    assert_eq!((lines.len(), remote.copy()), (0, was));
    remote.ask(ASK).1.unwrap();
    assert_eq!(remote.copy(), tip);
}

#[test]
fn those_that_ask_at_once_share_one_fetch() {
    let mut remote = Remote::new();
    let log = remote.through(&format!("sleep 0.3; {SERVE}"));
    let tip = remote.push();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| remote.ask(ASK).1.unwrap());
        }
    });
    assert_eq!(remote.copy(), tip);
    // One that asked only after the first ended may have made its own.
    assert!(calls(&log) < 8, "{}", calls(&log));
}

#[test]
fn a_remote_that_doesnt_answer_holds_up_only_the_first() {
    let mut remote = Remote::new();
    let log = remote.through("exec sleep 60");
    let ask = Ask {
        limit: Duration::from_millis(500),
        rest: Duration::from_secs(600),
        ..ASK
    };
    let asked = Instant::now();
    assert_eq!(remote.ask(ask).1.unwrap_err().kind, FailKind::TimedOut);
    assert!(asked.elapsed() < Duration::from_secs(20));
    assert_eq!(remote.ask(ask).1.unwrap_err().kind, FailKind::TimedOut);
    assert_eq!(calls(&log), 1);
    // One who wants it now asks again.
    let now = Ask {
        rest: Duration::ZERO,
        ..ask
    };
    assert_eq!(remote.ask(now).1.unwrap_err().kind, FailKind::TimedOut);
    assert_eq!(calls(&log), 2);
}

#[test]
fn a_remote_that_fails_at_once_is_asked_again() {
    let mut remote = Remote::new();
    let log = remote.through("echo 'ssh: no such host' >&2; exit 255");
    for tried in 1..3 {
        let e = remote.ask(FOR_CREATE).1.unwrap_err();
        assert_eq!((e.kind, calls(&log)), (FailKind::Failed, tried));
        assert_eq!(e.message, "ssh: no such host");
    }
    let said = std::fs::read_to_string(&log).unwrap();
    assert!(said.contains("BatchMode=yes"), "{said}");
}

#[test]
fn a_remote_that_needs_a_sign_in_fails_without_asking() {
    let mut remote = Remote::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/repo.git", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
            let said = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"r\"\r\n\
                        Content-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(said.as_bytes());
        }
    });
    git(remote.here.path(), &["remote", "set-url", "origin", &url]);
    let asked = remote.other.path().join(".git/asked");
    let askpass = remote.other.path().join(".git/askpass");
    let text = format!("#!/bin/sh\ntouch '{}'\necho x\n", asked.display());
    std::fs::write(&askpass, text).unwrap();
    std::fs::set_permissions(&askpass, std::fs::Permissions::from_mode(0o755)).unwrap();
    for name in ["GIT_ASKPASS", "SSH_ASKPASS"] {
        (remote.tools.env).push((name.into(), askpass.clone().into()));
    }
    let e = remote.ask(ASK).1.unwrap_err();
    assert_eq!(e.kind, FailKind::Failed);
    assert!(e.message.contains("could not read Username"), "{e}");
    assert!(!asked.exists());
}

#[test]
fn a_ref_another_git_holds_is_tried_again() {
    let remote = Remote::new();
    let tip = remote.push();
    let lock = (remote.here.path()).join(".git/refs/remotes/origin/main.lock");
    std::fs::write(&lock, "").unwrap();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(150));
            std::fs::remove_file(&lock).unwrap();
        });
        remote.ask(ASK).1.unwrap();
    });
    assert_eq!(remote.copy(), tip);
}

#[test]
fn one_that_waits_for_its_turn_can_be_stopped_and_runs_out_of_time() {
    let remote = Remote::new();
    let git_dir = remote.here.path().join(".git");
    let by = Instant::now() + Duration::from_secs(60);
    let held = turn(&git_dir, by, &AtomicBool::new(false)).unwrap();
    let stopped = remote.ask_until(ASK, &AtomicBool::new(true)).1;
    assert_eq!(stopped.unwrap_err().kind, FailKind::Stopped);
    let short = Ask {
        limit: Duration::from_millis(100),
        ..ASK
    };
    assert_eq!(remote.ask(short).1.unwrap_err().kind, FailKind::TimedOut);
    drop(held);
    remote.ask(ASK).1.unwrap();
}
