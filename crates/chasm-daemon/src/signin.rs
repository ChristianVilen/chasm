//! Whether each harness is signed in, in each profile, as the harness's
//! own status command says: `claude auth status --json`, `codex login
//! status` and `agy login --status`. Pi and OpenCode sign in to many model
//! providers, any of which may serve a session, so no single answer says
//! they can't run; they are taken as signed in.
//!
//! A check runs in the background the first time a profile's harness is
//! asked about, and again on [`Logins::recheck`] or after a turn ended
//! because the harness was signed out ([`Logins::forget`]). A turn that
//! completed says that it is signed in ([`Logins::worked`]). Only an answer
//! the command gives in a form Chasm knows counts as signed out: an
//! unknown answer, a failure or a timeout leaves the harness taken as
//! signed in, so a status command that changes never stops a session.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::Duration;

use chasm_model::Harness;
use serde_json::Value;

/// Set to `1` in a status check's environment: the agent was started
/// only to say whether it is signed in.
pub const CHECK_ENV: &str = "CHASM_SIGN_IN_CHECK";

/// How long a status check has to answer before it is killed.
const TIMEOUT: Duration = Duration::from_secs(15);

/// What a profile's harness was found to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Login {
    Checking,
    In,
    Out,
}

/// The sign-in state of each profile's harnesses, as last checked.
#[derive(Default)]
pub struct Logins {
    known: Mutex<HashMap<(String, Harness), Login>>,
    /// Told when a background check changed what is known.
    changed: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// A status check of `harness` in profile `profile`: its `program` run with
/// `env`, the profile's environment as a run gets it.
pub(crate) struct Check {
    pub profile: String,
    pub harness: Harness,
    pub program: String,
    pub env: BTreeMap<String, String>,
}

impl Logins {
    /// Has `changed` called whenever a background check changes what is
    /// known; once, at startup.
    pub fn on_change(&self, changed: impl Fn() + Send + Sync + 'static) {
        let _ = self.changed.set(Box::new(changed));
    }

    /// Whether `check`'s harness is known to be signed out in its profile.
    /// Never checked, it is checked in the background, and taken as signed
    /// in until that says otherwise.
    pub(crate) fn signed_out(self: &Arc<Self>, check: Check) -> bool {
        let key = (check.profile.clone(), check.harness);
        {
            let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
            match known.get(&key) {
                Some(login) => return *login == Login::Out,
                None => {
                    known.insert(key.clone(), Login::Checking);
                }
            }
        }
        let this = Arc::clone(self);
        let at = key.clone();
        let spawned = thread::Builder::new()
            .name("chasmd-sign-in".into())
            .spawn(move || {
                let login = run(&check);
                let mut known = this.known.lock().unwrap_or_else(|e| e.into_inner());
                // A recheck or forget since may have answered or cleared it.
                if known.get(&at) == Some(&Login::Checking) {
                    known.insert(at, login);
                    drop(known);
                    if login == Login::Out
                        && let Some(changed) = this.changed.get()
                    {
                        changed();
                    }
                }
            });
        if spawned.is_err() {
            self.forget(&key.0, key.1);
        }
        false
    }

    /// Checks each of `checks` again, at once, and keeps their answers.
    pub(crate) fn recheck(&self, checks: Vec<Check>) {
        let answers: Vec<_> = thread::scope(|scope| {
            let running: Vec<_> = (checks.iter())
                .map(|check| {
                    scope.spawn(move || ((check.profile.clone(), check.harness), run(check)))
                })
                .collect();
            running.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        known.clear();
        known.extend(answers);
    }

    /// Takes `harness`, which did some work, as signed in, whatever its
    /// status command said: whether it was found signed out.
    pub(crate) fn worked(&self, profile: &str, harness: Harness) -> bool {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        match known.get_mut(&(profile.to_owned(), harness)) {
            Some(login @ Login::Out) => {
                *login = Login::In;
                true
            }
            _ => false,
        }
    }

    /// Forgets what is known of `harness` in `profile`, so it is checked
    /// again next time it is asked about.
    pub(crate) fn forget(&self, profile: &str, harness: Harness) {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        known.remove(&(profile.to_owned(), harness));
    }
}

/// The arguments of `harness`'s status command, if it has one Chasm reads.
fn status_args(harness: Harness) -> Option<&'static [&'static str]> {
    match harness {
        Harness::Claude => Some(&["auth", "status", "--json"]),
        Harness::Codex => Some(&["login", "status"]),
        Harness::Agy => Some(&["login", "--status"]),
        Harness::Pi | Harness::OpenCode => None,
    }
}

/// Whether `harness` has a status command Chasm reads.
pub(crate) fn checks(harness: Harness) -> bool {
    status_args(harness).is_some()
}

/// Runs `check`'s status command and reads its answer.
fn run(check: &Check) -> Login {
    let Some(args) = status_args(check.harness) else {
        return Login::In;
    };
    match output(check, args) {
        Some((success, text)) if signed_out(check.harness, success, &text) => Login::Out,
        Some(_) => Login::In,
        None => Login::In,
    }
}

/// Whether `harness`'s status command, which exited with `success` and
/// printed `text` (its output and errors), says it is signed out.
pub(crate) fn signed_out(harness: Harness, success: bool, text: &str) -> bool {
    match harness {
        // `{"loggedIn": false, "authMethod": "none", …}`, exiting 1. It
        // counts an API key, a token in the environment and a cloud
        // provider as a login.
        Harness::Claude => claude_logged_in(text) == Some(false),
        // `Not logged in`, exiting 1.
        Harness::Codex => !success && text.lines().any(|l| l.trim() == "Not logged in"),
        // `Error: not signed in; run 'agy login' to sign in`, exiting 1.
        Harness::Agy => !success && text.contains("not signed in"),
        Harness::Pi | Harness::OpenCode => false,
    }
}

/// What `claude auth status --json` printed as `text` says, if it says.
fn claude_logged_in(text: &str) -> Option<bool> {
    let json = text.get(text.find('{')?..=text.rfind('}')?)?;
    serde_json::from_str::<Value>(json).ok()?["loggedIn"].as_bool()
}

/// Whether Claude's status command, run now, says outright that it is
/// signed in: unlike [`Logins::signed_out`], a failure or an unknown
/// answer doesn't count as signed in. Waits for the command.
pub(crate) fn claude_signed_in(check: &Check) -> bool {
    status_args(Harness::Claude)
        .and_then(|args| output(check, args))
        .is_some_and(|(_, text)| claude_logged_in(&text) == Some(true))
}

/// Runs `check.program` with `args`, and gives whether it exited 0 and
/// what it printed, or `None` if it couldn't run or didn't end in time.
fn output(check: &Check, args: &[&str]) -> Option<(bool, String)> {
    let mut env = check.env.clone();
    env.insert(CHECK_ENV.to_owned(), "1".to_owned());
    let cwd = (env.get("HOME"))
        .filter(|h| !h.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let mut command = Command::new(&check.program);
    command
        .args(args)
        .env_clear()
        .envs(&env)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    chasm_core::spawn::reset_signal_mask(&mut command);
    let child = chasm_core::spawn::spawn(&mut command).ok()?;
    #[cfg(unix)]
    let pid = child.id() as libc::pid_t;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("chasmd-sign-in-wait".into())
        .spawn(move || {
            let _ = tx.send(child.wait_with_output());
        })
        .ok()?;
    match rx.recv_timeout(TIMEOUT) {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push('\n');
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            Some((out.status.success(), text))
        }
        Ok(Err(_)) => None,
        Err(_) => {
            eprintln!(
                "chasmd: {} gave no sign-in status in {}s",
                check.program,
                TIMEOUT.as_secs()
            );
            // SAFETY: the group is the check's own, led by the child, which
            // the waiting thread hasn't reaped, so its ID is no one else's.
            #[cfg(unix)]
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_is_signed_out_only_when_its_status_says_so() {
        // Recorded from 2.1.325 with an empty CLAUDE_CONFIG_DIR.
        let out = r#"{
  "loggedIn": false,
  "authMethod": "none",
  "apiProvider": "firstParty",
  "configDirectory": "/tmp/c",
  "loginExpiresAt": null
}
"#;
        assert!(signed_out(Harness::Claude, false, out));
        let api_key = r#"{"loggedIn": true, "authMethod": "api_key",
            "apiKeySource": "ANTHROPIC_API_KEY"}"#;
        assert!(!signed_out(Harness::Claude, true, api_key));
        let subscription = r#"{"loggedIn": true, "authMethod": "claude.ai"}"#;
        assert!(!signed_out(Harness::Claude, true, subscription));
        // An older Claude without the command, or anything else.
        assert!(!signed_out(
            Harness::Claude,
            false,
            "error: unknown command 'auth'"
        ));
        assert!(!signed_out(Harness::Claude, false, ""));
    }

    #[test]
    fn codex_and_agy_are_signed_out_by_their_own_words() {
        // Recorded from codex-cli 0.178.0 and agy with an empty home.
        assert!(signed_out(Harness::Codex, false, "Not logged in\n\n"));
        assert!(!signed_out(
            Harness::Codex,
            true,
            "Logged in using ChatGPT\n"
        ));
        assert!(!signed_out(
            Harness::Codex,
            true,
            "Logged in using an API key - sk-…\n"
        ));
        assert!(!signed_out(
            Harness::Codex,
            false,
            "error: unrecognized subcommand"
        ));
        let agy = "\nError: not signed in; run 'agy login' to sign in\n";
        assert!(signed_out(Harness::Agy, false, agy));
        assert!(!signed_out(
            Harness::Agy,
            true,
            "Signed in as sam@example.com (Google OAuth).\n"
        ));
        assert!(!signed_out(
            Harness::Agy,
            false,
            "flag provided but not defined: -status"
        ));
        assert!(!signed_out(Harness::Pi, false, "Not logged in"));
        assert!(!signed_out(Harness::OpenCode, false, "Not logged in"));
    }

    #[cfg(unix)]
    fn script(dir: &std::path::Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("agent");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_str().unwrap().to_owned()
    }

    #[cfg(unix)]
    #[test]
    fn a_check_runs_the_harness_with_the_profiles_environment() {
        let dir = tempfile::tempdir().unwrap();
        // Signed out only in the profile whose CODEX_HOME is `empty`, and
        // only when asked as a check.
        let program = script(
            dir.path(),
            r#"[ "$1 $2 $CHASM_SIGN_IN_CHECK" = "login status 1" ] || exit 3
if [ "$CODEX_HOME" = empty ]; then echo 'Not logged in'; exit 1; fi
echo 'Logged in using ChatGPT'"#,
        );
        let check = |home: &str| Check {
            profile: home.to_owned(),
            harness: Harness::Codex,
            program: program.clone(),
            env: BTreeMap::from([
                ("CODEX_HOME".to_owned(), home.to_owned()),
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ]),
        };
        assert_eq!(run(&check("empty")), Login::Out);
        assert_eq!(run(&check("full")), Login::In);

        let logins = Logins::default();
        logins.recheck(vec![check("empty"), check("full")]);
        let known = logins.known.lock().unwrap().clone();
        assert_eq!(known[&("empty".to_owned(), Harness::Codex)], Login::Out);
        assert_eq!(known[&("full".to_owned(), Harness::Codex)], Login::In);
        assert!(!logins.worked("full", Harness::Codex), "nothing to correct");
        assert!(logins.worked("empty", Harness::Codex));
        assert!(!logins.worked("empty", Harness::Codex), "signed in");
        logins.forget("empty", Harness::Codex);
        assert!(
            !logins
                .known
                .lock()
                .unwrap()
                .contains_key(&("empty".to_owned(), Harness::Codex))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_check_that_fails_or_hangs_leaves_it_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let check = |program: String| Check {
            profile: "p".into(),
            harness: Harness::Claude,
            program,
            env: BTreeMap::new(),
        };
        assert_eq!(run(&check("/nonexistent/claude".into())), Login::In);
        let failing = check(script(dir.path(), "exit 1"));
        assert_eq!(run(&failing), Login::In);
        assert!(!claude_signed_in(&failing), "taken as, not said to be");
        let says = |answer: &str| {
            claude_signed_in(&check(script(dir.path(), &format!("echo '{answer}'"))))
        };
        assert!(says(r#"{"loggedIn": true}"#));
        assert!(!says(r#"{"loggedIn": false}"#));
        assert!(!says("{}"));
    }
}
