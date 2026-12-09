//! The environment direnv gives a folder, for the children chasmd starts
//! there as a shell would start them.
//!
//! `direnv export json` is run in the child's folder with a small
//! environment of its own, so an `.envrc` sees neither a profile's
//! credentials nor a run's token. What it prints is merged over the
//! environment chasmd built, except for the keys chasm controls
//! ([`Controlled`]), which keep their value. direnv's own trust decides
//! which `.envrc` runs: a blocked one is skipped, never allowed.
//!
//! The values may be secrets: they are never logged, and the keys applied
//! are the only thing that is recorded.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use chasm_catalog::proc::Run;

/// How long `direnv export json` has before it is skipped.
const TIMEOUT: Duration = Duration::from_secs(3);
/// The most of its output read.
const OUTPUT_CAP: usize = 1 << 20;
/// What direnv reads its configuration and its allow list from, which a
/// child's environment doesn't carry.
const OWN_CONFIG: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "DIRENV_CONFIG",
];

/// What direnv exports: a value to set, or `None` to unset.
pub(crate) type Exports = BTreeMap<String, Option<String>>;

/// Why direnv's environment was not applied.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Skipped {
    /// No `direnv` on `PATH`: nothing to say.
    Missing,
    /// The `.envrc` isn't allowed.
    Blocked,
    /// A short reason; never output of direnv or of the `.envrc`.
    Failed(String),
}

impl Skipped {
    pub(crate) fn describe(&self) -> Option<String> {
        match self {
            Skipped::Missing => None,
            Skipped::Blocked => Some("the .envrc is blocked; run `direnv allow` to use it".into()),
            Skipped::Failed(why) => Some(why.clone()),
        }
    }
}

/// The variables direnv exports in `dir`. `base` is the environment the
/// child would otherwise start with: its `PATH` finds `direnv`, and the
/// `.envrc` runs with it.
pub(crate) fn export(
    base: &BTreeMap<String, String>,
    parent: &BTreeMap<String, String>,
    dir: &Path,
) -> Result<Exports, Skipped> {
    export_within(base, parent, dir, TIMEOUT)
}

fn export_within(
    base: &BTreeMap<String, String>,
    parent: &BTreeMap<String, String>,
    dir: &Path,
    timeout: Duration,
) -> Result<Exports, Skipped> {
    let bin = find(base.get("PATH").map(String::as_str)).ok_or(Skipped::Missing)?;
    let mut command = Command::new(bin);
    command.args(["export", "json"]).env_clear();
    command.envs(base.iter().filter(|(k, _)| !k.starts_with("DIRENV_")));
    command.envs(
        parent
            .iter()
            .filter(|(k, _)| OWN_CONFIG.contains(&k.as_str())),
    );
    command
        .env("PWD", dir)
        .current_dir(dir)
        .stdin(Stdio::null());
    // SAFETY: sigemptyset and sigprocmask are async-signal-safe. chasmd
    // blocks its stop signals for its signal thread; direnv gets none
    // blocked, so the group's SIGTERM at the deadline reaches it.
    unsafe {
        command.pre_exec(|| {
            let mut none = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
    let mut run = Run::spawn(&mut command, OUTPUT_CAP)
        .map_err(|e| Skipped::Failed(format!("cannot start direnv: {e}")))?;
    run.stop_at_cap();
    let status = match run.wait(timeout) {
        Ok(Some(status)) => status,
        Ok(None) if run.stdout_truncated => {
            return Err(Skipped::Failed("direnv's output is too long".into()));
        }
        Ok(None) => {
            return Err(Skipped::Failed(format!(
                "direnv gave no answer in {}s",
                timeout.as_secs_f32()
            )));
        }
        Err(e) => return Err(Skipped::Failed(format!("cannot wait for direnv: {e}"))),
    };
    // A blocked `.envrc` is an error on stderr and an empty output, with
    // a success status.
    // Only direnv's own error line says so: an `.envrc` may print anything.
    let blocked = (run.log().text.lines())
        .any(|line| line.starts_with("direnv: error") && line.contains("is blocked"));
    if !status.success() {
        return Err(if blocked {
            Skipped::Blocked
        } else {
            Skipped::Failed(format!("direnv {status}"))
        });
    }
    if run.stdout.iter().all(u8::is_ascii_whitespace) {
        return if blocked {
            Err(Skipped::Blocked)
        } else {
            Ok(Exports::new())
        };
    }
    if run.stdout_truncated {
        return Err(Skipped::Failed("direnv's output is too long".into()));
    }
    serde_json::from_slice(&run.stdout)
        .map_err(|_| Skipped::Failed("direnv's output is not a JSON object".into()))
}

/// The executable `direnv` in `path`'s directories.
fn find(path: Option<&str>) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .map(|dir| dir.join("direnv"))
        .find(|bin| crate::launch::is_executable(bin))
}

/// What a direnv export may not change: keys chasm sets itself.
pub(crate) struct Controlled<'a>(pub &'a dyn Fn(&str) -> bool);

/// Merges `exports` into `env` and returns the keys it changed, sorted.
/// Not applied: direnv's own bookkeeping (`DIRENV_*`), names no
/// environment can hold, and keys `controlled` names, which keep chasm's
/// value or lack of one.
pub(crate) fn apply(
    env: &mut BTreeMap<String, String>,
    exports: Exports,
    controlled: Controlled<'_>,
) -> Vec<String> {
    let mut applied = BTreeSet::new();
    for (key, value) in exports {
        let valid = !key.is_empty() && !key.contains(['=', '\0']);
        if !valid || key.starts_with("DIRENV_") || (controlled.0)(&key) {
            continue;
        }
        match value {
            Some(value) if !value.contains('\0') => {
                env.insert(key.clone(), value);
                applied.insert(key);
            }
            Some(_) => {}
            None => {
                if env.remove(&key).is_some() {
                    applied.insert(key);
                }
            }
        }
    }
    applied.into_iter().collect()
}

/// Logs why direnv was skipped for `what` in `dir`, if there is
/// something to say.
pub(crate) fn log_skipped(what: &str, dir: &Path, skipped: &Skipped) {
    if let Some(why) = skipped.describe() {
        eprintln!(
            "chasmd: direnv not applied to {what} in {}: {why}",
            dir.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A directory with a `direnv` that runs `script`.
    fn fake(script: &str) -> (tempfile::TempDir, BTreeMap<String, String>) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("direnv");
        std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!("{}:/usr/bin:/bin", dir.path().display()),
            ),
            ("HOME".to_owned(), "/home/acme".to_owned()),
        ]);
        (dir, env)
    }

    fn run(script: &str) -> Result<Exports, Skipped> {
        let (dir, env) = fake(script);
        export_within(
            &env,
            &BTreeMap::new(),
            dir.path(),
            Duration::from_millis(500),
        )
    }

    #[test]
    fn exports_are_read_with_unsets() {
        let got = run(r#"echo '{"GH_HOST":"ghe.example.com","OLD":null}'"#).unwrap();
        assert_eq!(got["GH_HOST"].as_deref(), Some("ghe.example.com"));
        assert_eq!(got["OLD"], None);
    }

    #[test]
    fn a_missing_direnv_is_nothing_to_report() {
        let env = BTreeMap::from([("PATH".to_owned(), "/nonexistent".to_owned())]);
        let got = export(&env, &BTreeMap::new(), Path::new("/"));
        assert_eq!(got, Err(Skipped::Missing));
        assert_eq!(Skipped::Missing.describe(), None);
    }

    #[test]
    fn a_blocked_envrc_is_skipped() {
        let got = run(r#"echo "direnv: error /x/.envrc is blocked. Run direnv allow" >&2"#);
        assert_eq!(got, Err(Skipped::Blocked));
    }

    #[test]
    fn an_envrc_s_own_output_is_not_a_block() {
        let got = run(r#"echo "port 5432 is blocked" >&2; exit 2"#);
        assert!(matches!(got, Err(Skipped::Failed(_))), "{got:?}");
    }

    #[test]
    fn direnv_finds_its_own_configuration_where_chasmd_has_it() {
        let (dir, env) = fake(r#"printf '{"SEEN":"%s"}' "$XDG_DATA_HOME""#);
        let parent = BTreeMap::from([
            ("XDG_DATA_HOME".to_owned(), "/acme/data".to_owned()),
            ("ANTHROPIC_API_KEY".to_owned(), "sk-secret".to_owned()),
        ]);
        let got = export_within(&env, &parent, dir.path(), Duration::from_secs(2)).unwrap();
        assert_eq!(got["SEEN"].as_deref(), Some("/acme/data"));
    }

    #[test]
    fn no_envrc_is_an_empty_export() {
        assert_eq!(run("exit 0").unwrap(), Exports::new());
    }

    #[test]
    fn a_failing_direnv_is_skipped_without_its_output() {
        let Err(Skipped::Failed(why)) = run("echo hunter2 >&2; echo hunter2; exit 3") else {
            panic!("not skipped");
        };
        assert!(!why.contains("hunter2"), "{why}");
    }

    #[test]
    fn invalid_output_is_skipped_without_its_text() {
        let Err(Skipped::Failed(why)) = run("echo 'SECRET=hunter2'") else {
            panic!("not skipped");
        };
        assert!(!why.contains("hunter2"), "{why}");
    }

    #[test]
    fn a_slow_direnv_times_out() {
        let started = std::time::Instant::now();
        let got = run("sleep 30");
        assert!(matches!(got, Err(Skipped::Failed(_))));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn direnv_runs_in_the_folder_without_chasmd_s_direnv_state() {
        let (dir, mut env) =
            fake(r#"printf '{"SEEN_DIR":"%s","SEEN_STATE":"%s"}' "$PWD" "${DIRENV_DIR:-none}""#);
        env.insert("DIRENV_DIR".into(), "-/elsewhere".into());
        let got =
            export_within(&env, &BTreeMap::new(), dir.path(), Duration::from_secs(2)).unwrap();
        assert_eq!(got["SEEN_STATE"].as_deref(), Some("none"));
        let seen = got["SEEN_DIR"].as_deref().unwrap();
        assert_eq!(
            Path::new(seen).canonicalize().unwrap(),
            dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn apply_skips_names_no_environment_can_hold() {
        let mut env = BTreeMap::new();
        let exports: Exports = [("", Some("x")), ("A=B", Some("x")), ("OK", Some("a\0b"))]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.map(str::to_owned)))
            .collect();
        assert!(apply(&mut env, exports, Controlled(&|_| false)).is_empty());
        assert!(env.is_empty());
    }

    #[test]
    fn apply_keeps_what_chasm_controls_and_reports_key_names() {
        let mut env = BTreeMap::from([
            ("CLAUDE_CONFIG_DIR".to_owned(), "/profile".to_owned()),
            ("GONE".to_owned(), "x".to_owned()),
            ("PATH".to_owned(), "/usr/bin".to_owned()),
        ]);
        let exports: Exports = [
            ("CLAUDE_CONFIG_DIR", Some("/direnv")),
            ("CHASM_SESSION", Some("spoofed")),
            ("GH_HOST", Some("ghe.example.com")),
            ("GONE", None),
            ("ABSENT", None),
            ("DIRENV_DIFF", Some("blob")),
            ("PATH", Some("/acme/bin:/usr/bin")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.map(str::to_owned)))
        .collect();
        let controlled = |k: &str| k == "CLAUDE_CONFIG_DIR" || k.starts_with("CHASM_");
        let applied = apply(&mut env, exports, Controlled(&controlled));
        assert_eq!(applied, ["GH_HOST", "GONE", "PATH"]);
        assert_eq!(env["CLAUDE_CONFIG_DIR"], "/profile");
        assert_eq!(env["GH_HOST"], "ghe.example.com");
        assert!(!env.contains_key("GONE") && !env.contains_key("CHASM_SESSION"));
        assert!(!env.contains_key("DIRENV_DIFF"));
        assert_eq!(env["PATH"], "/acme/bin:/usr/bin");
    }
}
