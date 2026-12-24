#![cfg(unix)]
//! chasm's worktree lifecycle against workmux's, differentially.
//!
//! Each case builds two identical throwaway repositories. One gets
//! `workmux add --headless` and `workmux remove -f`, the other chasm's
//! create and remove; then the two are compared after each: worktrees,
//! refs (branches, bases, upstreams), the repository's git config, every
//! file outside `.git` (copies by content, symlinks by their raw target)
//! and each hook call (shell, argv, cwd, the `WM_*` environment), in
//! order. Where chasm differs on purpose, a [`Divergence`] checks both
//! sides' values and reconciles them; anything else must be equal. The
//! design doc's parity table names these cases and divergences.
//!
//! The test runs the `workmux` found on `PATH` and skips without one.
//! Neither side can reach the user's state: each has its own HOME, XDG
//! dirs, TMPDIR and git config, hook shells are recorders that log each
//! call and never run the command, `gh` is a fake answering from files,
//! and github.com is a local directory of bare repositories (only for
//! fetch and push, so remotes still show their GitHub URLs). tmux isn't
//! on the sandbox `PATH`; a stub there logs any call, and `TMUX_TMPDIR`
//! is private too.

#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use chasm_catalog::{Catalog, Project, Tools};
use chasm_worktree::pr::{self, PrPlan};
use chasm_worktree::{CreatePlan, CreateRequest, StepCtx, create, inspect, remove};

mod support;
use support::{link_script, on_path, real_git};

/// Logs a hook call, one NUL-terminated `key=value` field at a time, and
/// fails it if the command says `FAIL_HOOK`. Any call is recorded, so a
/// hook missing its environment shows as a difference, never runs.
const RECORDER: &str = r#"#!/bin/sh
name="$(basename "$0")"
rec() { printf '%s\0' "$1" >> "$RECORD"; }
rec "shell=$name"
for a in "$@"; do rec "arg=$a"; done
rec "cwd=$(pwd -P)"
if [ -n "$CHASM_HANDLE" ]; then
  WM_HANDLE=$CHASM_HANDLE WORKMUX_HANDLE=$CHASM_HANDLE WM_WORKTREE_PATH=$CHASM_WORKTREE WM_PROJECT_ROOT=$CHASM_PROJECT_ROOT
  if [ -n "$CHASM_CONFIG_DIR" ]; then WM_CONFIG_DIR=$CHASM_CONFIG_DIR; fi
fi
for v in WM_HANDLE WORKMUX_HANDLE WM_WORKTREE_PATH WM_PROJECT_ROOT WM_CONFIG_DIR; do
  eval "set=\${$v+x} val=\${$v-}"
  [ -n "$set" ] && rec "$v=$val"
done
rec end
case "$*" in *FAIL_HOOK*) exit 3 ;; esac
exit 0
"#;

/// Answers workmux's `gh pr view N` and chasm's `gh api graphql` query
/// for pull request N from `gh/view-N.json` and `gh/graphql-N.json`.
const GH: &str = r#"#!/bin/sh
dir="$(dirname "$0")/../gh"
case "$1 $2" in
  "pr view") n="$3"; f="$dir/view-$n.json" ;;
  "api graphql") n="$(printf '%s' "$*" | sed -n 's/.*pullRequest(number:\([0-9]*\)).*/\1/p')"; f="$dir/graphql-$n.json" ;;
  *) echo "parity gh: unexpected: $*" >&2; exit 2 ;;
esac
[ -e "$f" ] && exec cat "$f"
echo "parity gh: no pull request $n" >&2
exit 1
"#;

const TMUX: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$(dirname "$0")/../tmux.log"
exit 1
"#;

/// git with chasm's and workmux's own configuration only, fetching and
/// pushing to the test's forge (`CHASM_PARITY_FORGE`) in place of GitHub.
/// Only those commands rewrite: everything else reads the GitHub remote
/// URL as it is. `CHASM_PARITY_GIT` is the real git.
const GIT: &str = r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="${GIT_CONFIG_GLOBAL:-/dev/null}"
case " $* " in *" fetch "*|*" push "*|*" ls-remote "*|*" pull "*)
  exec "$CHASM_PARITY_GIT" -c "url.file://$CHASM_PARITY_FORGE/.insteadOf=https://github.com/" \
    -c "url.file://$CHASM_PARITY_FORGE/.insteadOf=git@github.com:" "$@" ;;
esac
exec "$CHASM_PARITY_GIT" "$@"
"#;

/// The scrubbed global config's hook shell, replaced by a recorder.
const REAL_HOOK_SHELL: &str = "/home/user/.local/bin/workmux-hook-bash";

fn fixture(name: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    fs::read_to_string(dir.join(name)).unwrap()
}

/// The workmux to compare with; with `CHASM_PARITY_REQUIRE_WORKMUX` set,
/// its absence fails the test rather than skipping it.
fn workmux() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    let found = FOUND.get_or_init(|| on_path("workmux")).as_deref();
    assert!(
        found.is_some() || std::env::var_os("CHASM_PARITY_REQUIRE_WORKMUX").is_none(),
        "CHASM_PARITY_REQUIRE_WORKMUX is set and workmux isn't on PATH"
    );
    found
}

/// What a case creates.
#[derive(Clone, Copy)]
enum Create {
    Branch {
        name: &'static str,
        base: Option<&'static str>,
    },
    Pr(u64),
}

/// A difference chasm keeps on purpose; each is a row of the design's
/// parity table. Applying one checks that both sides show it, then
/// makes them alike.
#[derive(Clone, Copy, Debug)]
enum Divergence {
    /// A failed setup: workmux rolls the worktree and a new branch back,
    /// chasm keeps both so the step can be retried (design decision 8).
    /// Both stop at the failed hook.
    SetupKept,
    /// A fork's pull request branch: workmux always names it
    /// `<owner>-<branch>`, chasm `pr-<number>-<branch>`.
    ForkBranchName {
        workmux: &'static str,
        chasm: &'static str,
    },
    /// An existing branch given a base: workmux ignores the base, chasm
    /// refuses rather than check out something other than asked.
    BaseOfExistingBranchRefused,
    /// A directory in the way of the new worktree, not one git knows:
    /// workmux deletes it, chasm refuses and leaves it to the user.
    OccupiedPathRefused,
    /// A pull request branch: chasm also sets `branch.<b>.pushRemote` to
    /// the head's remote, over any `remote.pushDefault`.
    PushRemote {
        branch: &'static str,
        remote: &'static str,
    },
    /// A pull request branch named otherwise than its head branch: chasm
    /// has a plain push go to its upstream while it is checked out.
    PushUpstream { branch: &'static str },
}

struct Case {
    name: &'static str,
    /// The global config; [`REAL_HOOK_SHELL`] is swapped for a recorder.
    global: Option<String>,
    /// Committed files, project configs among them: path, text.
    tracked: Vec<(&'static str, String)>,
    /// More setup of the repository, after the first commit.
    setup: fn(&Side),
    /// Where creation starts, relative to the main worktree.
    start: &'static str,
    create: Create,
    /// Removes what was created, keeping its branch if `Some(true)`.
    remove: Option<bool>,
    /// Removal stops at a failed hook rather than removing.
    remove_fails: bool,
    divergences: Vec<Divergence>,
    /// More checks of what both sides did: the phase (`add` or
    /// `remove`) and workmux's side, which chasm's matched.
    check: fn(&str, &Observed),
}

impl Case {
    fn new(name: &'static str, project: &str) -> Self {
        Self {
            name,
            global: Some(fixture("global.config.yaml")),
            tracked: vec![(".workmux.yaml", project.to_owned())],
            setup: |_| {},
            start: "",
            create: Create::Branch {
                name: "feature/Login",
                base: None,
            },
            remove: Some(false),
            remove_fails: false,
            divergences: Vec::new(),
            check: |_, _| {},
        }
    }
}

/// Ignored files the real configs name, as a repository has them.
const UNTRACKED: &[(&str, &str)] = &[
    (".env", "SECRET=1\n"),
    (".envrc", "dotenv\n"),
    ("data.db", "SQLite format 3\0\x01\x02"),
    ("sessions.db", "sessions\n"),
    ("history/2026-01-01-plan.md", "# plan\n"),
    ("history/notes/a.md", "a\n"),
    ("CLAUDE.local.md", "local notes\n"),
    (".claude/settings.local.json", "{}\n"),
    (".ignore", "target/\n"),
    ("AGENTS.md", "agents\n"),
    ("bot/testdata/case.json", "{}\n"),
    ("stuff/x", "x\n"),
    ("App/provider.json", "{\"key\":1}\n"),
    (".qa-copy.txt", "qa\n"),
    (".qa-shared/s", "s\n"),
];

const GITIGNORE: &str = ".env\n.envrc\n*.db\nhistory/\nCLAUDE.local.md\n.claude/settings.local.json\n\
.ignore\nAGENTS.md\nbot/testdata/\nstuff/\nApp/provider.json\n.qa-*\nnode_modules/\n\
conf/\n*.local\ntree/\nlinked-dir\ncache/\ndeep/\n";

/// One side's sandbox: `<root>/repo` cloned from `<root>/forge`'s
/// acme/widget, with tools and an environment of its own.
struct Side {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    tools: Tools,
}

impl Side {
    fn new(label: &str, case: &Case) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("parity-{label}-"))
            .tempdir()
            .unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for sub in [
            "bin", "home", "xdg", "state", "cache", "data", "tmp", "tmux", "gh",
        ] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        let bin = root.join("bin");
        for shell in ["global-shell", "bash"] {
            link_script(&bin.join(shell), RECORDER);
        }
        link_script(&bin.join("gh"), GH);
        link_script(&bin.join("tmux"), TMUX);
        link_script(&bin.join("git"), GIT);
        let forge = root.join("forge");
        let mut path = OsString::from(&bin);
        path.push(":/usr/bin:/bin");
        let at = |sub: &str| OsString::from(root.join(sub));
        let date: OsString = "2026-01-01T00:00:00Z".into();
        let env: Vec<(OsString, OsString)> = vec![
            ("PATH".into(), path),
            ("HOME".into(), at("home")),
            ("XDG_CONFIG_HOME".into(), at("xdg")),
            ("XDG_STATE_HOME".into(), at("state")),
            ("XDG_CACHE_HOME".into(), at("cache")),
            ("XDG_DATA_HOME".into(), at("data")),
            ("TMPDIR".into(), at("tmp")),
            ("TMUX_TMPDIR".into(), at("tmux")),
            ("RECORD".into(), at("record")),
            ("CHASM_PARITY_GIT".into(), real_git().into()),
            ("CHASM_PARITY_FORGE".into(), forge.into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_ALLOW_PROTOCOL".into(), "file".into()),
            ("WORKMUX_NO_UPDATE_CHECK".into(), "1".into()),
            ("GIT_AUTHOR_NAME".into(), "t".into()),
            ("GIT_AUTHOR_EMAIL".into(), "t@t".into()),
            ("GIT_COMMITTER_NAME".into(), "t".into()),
            ("GIT_COMMITTER_EMAIL".into(), "t@t".into()),
            ("GIT_AUTHOR_DATE".into(), date.clone()),
            ("GIT_COMMITTER_DATE".into(), date),
        ];
        let tools = Tools {
            git: "git".into(),
            env,
            lease: None,
            worktree: Default::default(),
        };
        let repo = root.join("repo");
        let mut side = Self {
            _dir: dir,
            root,
            repo,
            tools,
        };
        side.seed(case);
        side
    }

    fn seed(&mut self, case: &Case) {
        if let Some(global) = &case.global {
            let shell = self.root.join("bin/global-shell");
            let text = global.replace(REAL_HOOK_SHELL, &shell.to_string_lossy());
            assert!(
                !text.contains("hook_shell") || text.contains(&*shell.to_string_lossy()),
                "the global hook_shell isn't the recorder"
            );
            let global = chasm_worktree::workmux::convert(&text, None).unwrap();
            let personal = chasm_config::parse(&global.personal, "test", &self.root)
                .config
                .unwrap()
                .worktree
                .defaults;
            self.tools.worktree = chasm_config::worktree::parse_project(&global.project, &personal)
                .unwrap()
                .defaults;
            fs::create_dir_all(self.root.join("xdg/workmux")).unwrap();
            fs::write(self.root.join("xdg/workmux/config.yaml"), text).unwrap();
        }
        fs::create_dir(&self.repo).unwrap();
        self.git(&self.repo, &["init", "-q", "-b", "main"]);
        let mut tracked = vec![
            ("README", "hello\n".to_owned()),
            (".gitignore", GITIGNORE.to_owned()),
            ("CLAUDE.md", "tracked\n".to_owned()),
            ("bot/main.go", "package main\n".to_owned()),
            ("App/main.swift", "print(1)\n".to_owned()),
        ];
        tracked.extend(case.tracked.iter().cloned());
        for (path, text) in &tracked {
            self.write(path, text);
            if path.ends_with(".workmux.yaml") {
                let project = chasm_worktree::workmux::convert(text, Some("claude")).unwrap();
                self.write(
                    &path.replace(".workmux.yaml", ".chasm.yaml"),
                    &project.project,
                );
            }
        }
        self.git(&self.repo, &["add", "-A"]);
        self.git(&self.repo, &["commit", "-q", "-m", "init"]);
        let acme = self.root.join("forge/acme/widget.git");
        fs::create_dir_all(acme.parent().unwrap()).unwrap();
        self.git(
            &self.root,
            &["clone", "-q", "--bare", "repo", acme.to_str().unwrap()],
        );
        for args in [
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/widget.git",
            ][..],
            &["fetch", "-q", "origin"],
            &["remote", "set-head", "origin", "main"],
            &["branch", "-q", "-u", "origin/main", "main"],
        ] {
            self.git(&self.repo, args);
        }
        (case.setup)(self);
        for (path, text) in UNTRACKED {
            self.write(path, text);
        }
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.repo.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn command(&self, program: &Path, cwd: &Path) -> Command {
        let mut cmd = Command::new(program);
        cmd.env_clear()
            .envs(self.tools.env.iter().cloned())
            .current_dir(cwd)
            .stdin(Stdio::null());
        cmd
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self
            .command(&self.root.join("bin/git"), cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn project(&self) -> Project {
        Catalog::load(&self.tools, &self.repo).unwrap().project
    }

    fn normalize(&self, text: &str) -> String {
        text.replace(&*self.root.to_string_lossy(), "<ROOT>")
    }

    /// The worktrees other than the main one.
    fn linked(&self) -> Vec<PathBuf> {
        self.git(&self.repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter_map(|l| l.strip_prefix("worktree "))
            .map(PathBuf::from)
            .filter(|p| *p != self.repo)
            .collect()
    }

    /// Takes the hook calls recorded since the last time.
    fn hooks(&self) -> Vec<Vec<String>> {
        let path = self.root.join("record");
        let bytes = fs::read(&path).unwrap_or_default();
        let _ = fs::remove_file(&path);
        let text = String::from_utf8(bytes).unwrap();
        let mut calls = Vec::new();
        let mut call = Vec::new();
        for field in text.split_terminator('\0') {
            if field == "end" {
                calls.push(std::mem::take(&mut call));
            } else {
                call.push(
                    self.normalize(field)
                        .replace("$CHASM_WORKTREE", "$WM_WORKTREE_PATH")
                        .replace("$CHASM_HANDLE", "$WM_HANDLE")
                        .replace("$CHASM_CONFIG_DIR", "$WM_CONFIG_DIR")
                        .replace("$CHASM_PROJECT_ROOT", "$WM_PROJECT_ROOT"),
                );
            }
        }
        assert!(call.is_empty(), "a hook record was cut short: {call:?}");
        calls
    }

    fn observe(&self, outcome: Result<(), String>) -> Observed {
        let lines = |args: &[&str]| -> Vec<String> {
            self.git(&self.repo, args)
                .lines()
                .map(|l| self.normalize(l))
                .collect()
        };
        let mut config = lines(&["config", "--local", "--list"]);
        config.sort();
        let refs = lines(&["for-each-ref", "--format=%(refname) %(objectname)"])
            .into_iter()
            .filter(|r| !r.starts_with("refs/chasm/"))
            .collect();
        let mut files = BTreeMap::new();
        walk(&self.root, &self.root, &mut files);
        Observed {
            ok: outcome.is_ok(),
            error: outcome.err(),
            worktrees: lines(&["worktree", "list", "--porcelain"]),
            refs,
            config,
            files: files
                .into_iter()
                .map(|(k, v)| (k, v.map(|v| self.normalize(&v))))
                .collect(),
            hooks: self.hooks(),
        }
    }

    // workmux

    /// Runs workmux, returning its stdout.
    fn workmux(&self, cwd: &Path, args: &[&str]) -> Result<String, String> {
        let out = self
            .command(workmux().unwrap(), cwd)
            .args(args)
            .output()
            .unwrap();
        if out.status.success() {
            Ok(String::from_utf8(out.stdout).unwrap())
        } else {
            Err(format!(
                "workmux {args:?} ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// Runs `workmux add`, returning its JSON receipt.
    fn workmux_add(&self, case: &Case) -> Result<serde_json::Value, String> {
        let n;
        let mut args = vec!["add"];
        match case.create {
            Create::Branch { name, base } => {
                args.push(name);
                if let Some(base) = base {
                    args.extend(["--base", base]);
                }
            }
            Create::Pr(number) => {
                n = number.to_string();
                args.extend(["--pr", &n]);
            }
        }
        args.extend(["--headless", "--json"]);
        let out = self.workmux(&self.repo.join(case.start), &args)?;
        Ok(serde_json::from_str(&out).unwrap_or_else(|e| panic!("receipt {out:?}: {e}")))
    }

    fn workmux_remove(&self, path: &Path, keep_branch: bool) -> Result<(), String> {
        let handle = path.file_name().unwrap().to_str().unwrap();
        let mut args = vec!["remove", "-f"];
        if keep_branch {
            args.push("-k");
        }
        args.push(handle);
        self.workmux(&self.repo, &args).map(drop)
    }

    // chasm

    fn chasm_add(&self, case: &Case) -> Result<(), String> {
        let project = self.project();
        let plan: CreatePlan = match case.create {
            Create::Branch { name, base } => create::plan(
                &self.tools,
                &project,
                &CreateRequest {
                    branch: Some(name),
                    generated: None,
                    base,
                    start: Some(&self.repo.join(case.start)),
                },
            )?,
            Create::Pr(number) => {
                let repo = pr::repo(&self.tools, &Default::default(), &project, None)?;
                let head = chasm_catalog::pulls::head(
                    &self.tools,
                    &self.root.join("bin/gh"),
                    &repo,
                    number,
                    Duration::from_secs(30),
                )
                .map_err(|e| format!("{e:?}"))?
                .ok_or("no such pull request")?;
                match pr::plan(&self.tools, &Default::default(), &project, &head)? {
                    PrPlan::Create(plan) => *plan,
                    PrPlan::Existing { path, .. } => {
                        return Err(format!("opened {}", path.display()));
                    }
                }
            }
        };
        let stop = AtomicBool::new(false);
        let mut ctx = StepCtx {
            tools: &self.tools,
            timeout: Duration::from_secs(30),
            stop: &stop,
            on_line: &mut |_| {},
            on_progress: &mut |_| {},
            on_spawn: &mut |_| {},
        };
        for i in 0..plan.steps.len() {
            plan.run(i, &mut ctx)
                .map_err(|e| format!("{:?}: {e}", plan.steps[i]))?;
        }
        Ok(())
    }

    fn chasm_remove(&self, path: &Path, keep_branch: bool) -> Result<(), String> {
        let project = self.project();
        let found = inspect::inspect(&self.tools, &project, path)?;
        let plan = remove::plan(&self.tools, &project, path, !keep_branch)?;
        let stop = AtomicBool::new(false);
        let mut ctx = StepCtx {
            tools: &self.tools,
            timeout: Duration::from_secs(30),
            stop: &stop,
            on_line: &mut |_| {},
            on_progress: &mut |_| {},
            on_spawn: &mut |_| {},
        };
        let removed = plan
            .run(
                found.token.as_ref().unwrap(),
                None,
                1_796_563_845_000,
                &mut ctx,
                &mut |_| {},
            )
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(removed.config_error, None);
        assert!(
            removed
                .snapshot
                .reference
                .starts_with("refs/chasm/removed/"),
            "{removed:?}"
        );
        if !keep_branch {
            assert!(
                matches!(removed.branch, remove::BranchOutcome::Deleted { .. }),
                "{removed:?}"
            );
        }
        Ok(())
    }
}

/// A file outside `.git`: a directory, a file's mode and contents, or a
/// symlink's raw target.
type Entry = Option<String>;

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Entry>) {
    const SKIP: &[&str] = &[
        "bin", "home", "xdg", "state", "cache", "data", "tmp", "tmux", "gh", "forge", "record",
        "tmux.log",
    ];
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" || (dir == root && SKIP.contains(&name.as_str())) {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&path).unwrap();
            out.insert(rel, Some(format!("-> {}", target.display())));
        } else if meta.is_dir() {
            out.insert(format!("{rel}/"), None);
            walk(root, &path, out);
        } else {
            let mode = meta.permissions().mode() & 0o111;
            let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
            out.insert(rel, Some(format!("{mode:o} {text}")));
        }
    }
}

#[derive(Debug, PartialEq)]
struct Observed {
    ok: bool,
    /// Not compared: the two word their errors apart.
    error: Option<String>,
    worktrees: Vec<String>,
    refs: Vec<String>,
    config: Vec<String>,
    files: BTreeMap<String, Entry>,
    hooks: Vec<Vec<String>>,
}

impl Observed {
    fn replace(&mut self, from: &str, to: &str) {
        let fix = |s: &mut String| *s = s.replace(from, to);
        self.worktrees.iter_mut().for_each(fix);
        self.refs.iter_mut().for_each(fix);
        self.config.iter_mut().for_each(fix);
        // In git's order, by name.
        self.refs.sort();
        self.config.sort();
        self.files = std::mem::take(&mut self.files)
            .into_iter()
            .map(|(k, v)| (k.replace(from, to), v.map(|v| v.replace(from, to))))
            .collect();
        self.hooks.iter_mut().flatten().for_each(fix);
    }

    /// Takes `line` out of the config, failing if it isn't there.
    fn take_config(&mut self, line: &str, side: &str) {
        let at = self.config.iter().position(|l| l == line);
        let at = at.unwrap_or_else(|| panic!("{side} lacks config {line:?}: {:?}", self.config));
        self.config.remove(at);
    }
}

fn assert_same(case: &Case, phase: &str, workmux: &Observed, chasm: &Observed) {
    let mut wm = workmux.clone_compared();
    let mut gs = chasm.clone_compared();
    wm.error = None;
    gs.error = None;
    // Each records a branch's base under a key of its own.
    for line in &mut gs.config {
        if line.starts_with("branch.") {
            *line = line.replacen(".chasm-base=", ".workmux-base=", 1);
        }
    }
    gs.config.sort();
    if wm != gs {
        let mut diff = String::new();
        let fields: [(&str, String, String); 6] = [
            ("ok", format!("{:?}", wm.ok), format!("{:?}", gs.ok)),
            (
                "worktrees",
                format!("{:#?}", wm.worktrees),
                format!("{:#?}", gs.worktrees),
            ),
            ("refs", format!("{:#?}", wm.refs), format!("{:#?}", gs.refs)),
            (
                "config",
                format!("{:#?}", wm.config),
                format!("{:#?}", gs.config),
            ),
            (
                "files",
                format!("{:#?}", wm.files),
                format!("{:#?}", gs.files),
            ),
            (
                "hooks",
                format!("{:#?}", wm.hooks),
                format!("{:#?}", gs.hooks),
            ),
        ];
        for (name, a, b) in fields {
            if a != b {
                diff.push_str(&format!("--- {name}\nworkmux: {a}\nchasm: {b}\n"));
            }
        }
        panic!(
            "{} after {phase}: workmux and chasm differ\nworkmux error: {:?}\nchasm error: {:?}\n{diff}",
            case.name, workmux.error, chasm.error
        );
    }
}

impl Observed {
    fn clone_compared(&self) -> Observed {
        Observed {
            ok: self.ok,
            error: self.error.clone(),
            worktrees: self.worktrees.clone(),
            refs: self.refs.clone(),
            config: self.config.clone(),
            files: self.files.clone(),
            hooks: self.hooks.clone(),
        }
    }
}

/// The config line of [`Divergence::PushUpstream`].
fn push_upstream(branch: &str) -> String {
    format!("includeif.onbranch:{branch}.path=chasm-push-upstream.config")
}

/// Each side and the worktree it made, when a case keeps them.
struct Made {
    workmux: (Side, PathBuf),
    chasm: (Side, PathBuf),
}

/// Runs `case`; returns what each side made if the case doesn't remove
/// it, `None` if it does or the test is skipped.
fn run(case: Case) -> Option<Made> {
    let Some(bin) = workmux() else {
        eprintln!("{}: skipped, no workmux on PATH", case.name);
        return None;
    };
    let wm = Side::new("workmux", &case);
    let gs = Side::new("chasm", &case);
    let before = (wm.observe(Ok(())), gs.observe(Ok(())));
    assert_same(&case, "seeding", &before.0, &before.1);
    assert!(before.0.ok, "{}", bin.display());

    let added = wm.workmux_add(&case);
    let receipt = added.as_ref().ok().cloned();
    let mut a = wm.observe(added.map(drop));
    let mut b = gs.observe(gs.chasm_add(&case));
    // workmux's tmux calls go to the stub; it must make none on adding.
    let tmux = fs::read_to_string(wm.root.join("tmux.log")).unwrap_or_default();
    assert!(tmux.is_empty(), "workmux called tmux: {tmux}");
    let wm_path = wm.linked().pop();
    let gs_path = gs.linked().pop();
    // workmux records a worktree it made headless as such.
    if let Some(path) = &wm_path {
        let handle = path.file_name().unwrap().to_string_lossy();
        a.take_config(
            &format!("workmux.worktree.{handle}.attachment=headless"),
            "workmux",
        );
    }
    for d in &case.divergences {
        match *d {
            Divergence::SetupKept => {
                assert!(!a.ok && !b.ok, "{a:#?}\n{b:#?}");
                assert_eq!(a.hooks, b.hooks, "both stop at the failed hook");
                assert!(
                    a.hooks
                        .last()
                        .is_some_and(|h| h.iter().any(|f| f.contains("FAIL_HOOK")))
                );
                assert!(wm_path.is_none(), "workmux rolls back: {a:#?}");
                assert_eq!(a.refs, before.0.refs, "workmux deletes the new branch");
                let path = gs_path.as_ref().expect("chasm keeps the worktree");
                assert!(path.is_dir());
                return None;
            }
            Divergence::BaseOfExistingBranchRefused => {
                assert!(a.ok && !b.ok, "{a:#?}\n{b:#?}");
                assert!(
                    b.error.as_deref().unwrap().contains("no new base"),
                    "{b:#?}"
                );
                assert_eq!(b.refs, before.1.refs);
                return None;
            }
            Divergence::OccupiedPathRefused => {
                assert!(a.ok && !b.ok, "{a:#?}\n{b:#?}");
                assert!(
                    b.error.as_deref().unwrap().contains("isn't empty"),
                    "{b:#?}"
                );
                assert_eq!(b.files, before.1.files, "chasm leaves the directory");
                let stray = "repo__worktrees/feature-login/stray";
                assert!(!a.files.contains_key(stray), "workmux deletes it");
                return None;
            }
            Divergence::ForkBranchName { workmux, chasm } => {
                a.replace(workmux, chasm);
            }
            Divergence::PushRemote { branch, remote } => {
                b.take_config(&format!("branch.{branch}.pushremote={remote}"), "chasm");
            }
            Divergence::PushUpstream { branch } => {
                b.take_config(&push_upstream(branch), "chasm");
            }
        }
    }
    assert!(a.ok, "{}: workmux add failed: {:?}", case.name, a.error);
    assert_same(&case, "add", &a, &b);
    // workmux's own account agrees with what was observed, so the two
    // can't agree on having done nothing.
    let receipt = receipt.unwrap();
    let (wm_path, gs_path) = (wm_path.unwrap(), gs_path.unwrap());
    assert_eq!(receipt["worktree_path"].as_str(), wm_path.to_str());
    assert_eq!(
        receipt["post_create_hooks_run"].as_u64(),
        Some(a.hooks.len() as u64)
    );
    (case.check)("add", &a);

    let Some(keep) = case.remove else {
        return Some(Made {
            workmux: (wm, wm_path),
            chasm: (gs, gs_path),
        });
    };
    // Records of the worktree, and of another one, which must stay.
    for side in [&wm, &gs] {
        let handle = side.linked()[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for key in [
            format!("workmux.worktree.{handle}.mode"),
            "workmux.worktree.other.mode".to_owned(),
        ] {
            side.git(&side.repo, &["config", "--local", &key, "window"]);
        }
    }
    let mut a = wm.observe(wm.workmux_remove(&wm_path, keep));
    let mut b = gs.observe(gs.chasm_remove(&gs_path, keep));
    if wm.linked().contains(&wm_path) {
        let handle = wm_path.file_name().unwrap().to_string_lossy();
        a.take_config(
            &format!("workmux.worktree.{handle}.attachment=headless"),
            "workmux",
        );
    }
    for d in &case.divergences {
        if let Divergence::ForkBranchName { workmux, chasm } = *d {
            a.replace(workmux, chasm);
        }
        if let Divergence::PushRemote { branch, remote } = *d
            && keep
        {
            b.take_config(&format!("branch.{branch}.pushremote={remote}"), "chasm");
        }
        if let Divergence::PushUpstream { branch } = *d
            && keep
        {
            b.take_config(&push_upstream(branch), "chasm");
        }
    }
    assert_same(&case, "remove", &a, &b);
    if case.remove_fails {
        assert!(!a.ok, "{a:#?}");
        assert!(
            a.hooks
                .last()
                .is_some_and(|h| h.iter().any(|f| f.contains("FAIL_HOOK")))
        );
        assert_eq!(wm.linked(), [wm_path]);
    } else {
        assert!(a.ok, "{}: workmux remove failed: {:?}", case.name, a.error);
        assert!(wm.linked().is_empty());
    }
    (case.check)("remove", &a);
    // Removing asks after workmux's sidebar, which the stub refuses.
    let tmux = fs::read_to_string(wm.root.join("tmux.log")).unwrap_or_default();
    assert!(
        tmux.lines()
            .all(|l| l.starts_with("display-message -p ") || l.starts_with("show-option -gqv ")),
        "workmux called tmux: {tmux}"
    );
    None
}

// Real configurations with hooks and package-level config lookup.

#[test]
fn real_hooks_and_pre_remove() {
    run(Case {
        remove: Some(true),
        ..Case::new(
            "hooks-and-pre-remove",
            &fixture("hooks-and-pre-remove.workmux.yaml"),
        )
    });
}

#[test]
fn real_monorepo_from_its_package() {
    run(Case {
        tracked: vec![
            (
                "packages/app/.workmux.yaml",
                fixture("monorepo.workmux.yaml"),
            ),
            ("packages/app/package.json", "{}\n".into()),
        ],
        setup: |side| {
            side.write("packages/app/.env", "APP=1\n");
            side.write("packages/app/.envrc", "dotenv\n");
        },
        start: "packages/app",
        ..Case::new("monorepo", "")
    });
}

#[test]
fn real_multiline_hook() {
    run(Case {
        remove: Some(true),
        ..Case::new("multiline-hook", &fixture("multiline-hook.workmux.yaml"))
    });
}

// Config lookup and merging.

#[test]
fn default_shell_and_global_defaults() {
    run(Case {
        global: Some("pre_remove: [global-pre]\nfiles: {copy: [data.db]}".into()),
        ..Case::new(
            "default-shell",
            "post_create: [before, after]\nfiles: {symlink: [history]}",
        )
    });
}

/// Whether a hook call's argv has `text`.
fn ran(o: &Observed, text: &str) -> bool {
    o.hooks
        .iter()
        .flatten()
        .any(|f| f.starts_with("arg=") && f.contains(text))
}

// Files.

#[test]
fn file_globs_directories_and_links() {
    run(Case {
        setup: |side| {
            side.write("conf/a.toml", "a\n");
            side.write("conf/b.toml", "b\n");
            side.write("conf/c.txt", "c\n");
            side.write("tree/one", "1\n");
            side.write("tree/sub/two", "2\n");
            std::os::unix::fs::symlink("one", side.repo.join("tree/link")).unwrap();
            std::os::unix::fs::symlink("missing", side.repo.join("tree/dangling")).unwrap();
            side.write("cache/blob", "blob\n");
            side.write("deep/a/b.local", "deep\n");
        },
        ..Case::new(
            "file-globs",
            "files:\n  copy: ['conf/*.toml', 'nomatch/*.x', missing.txt, tree, 'deep/*/*.local']\n  \
             symlink: [cache/, CLAUDE.md, 'bot/testdata', .claude/settings.local.json]\n",
        )
    });
}

#[test]
fn a_copied_source_symlink_is_followed() {
    run(Case {
        setup: |side| {
            side.write("shared/settings.json", "{}\n");
            std::os::unix::fs::symlink("shared", side.repo.join("linked-dir")).unwrap();
        },
        ..Case::new("copy-source-symlink", "files:\n  copy: [linked-dir]\n")
    });
}

// Branches, bases and paths.

#[test]
fn a_configured_base_and_one_given() {
    let setup = |side: &Side| {
        side.git(&side.repo, &["branch", "-q", "develop"]);
        side.git(&side.repo, &["checkout", "-q", "-b", "release"]);
        side.git(&side.repo, &["commit", "-q", "--allow-empty", "-m", "rel"]);
        side.git(&side.repo, &["checkout", "-q", "main"]);
    };
    run(Case {
        setup,
        ..Case::new("configured-base", "base_branch: release\n")
    });
    run(Case {
        setup,
        create: Create::Branch {
            name: "feature/Login",
            base: Some("origin/main"),
        },
        ..Case::new("given-base", "base_branch: release\n")
    });
    run(Case {
        setup,
        ..Case::new("auto-base", "base_branch: auto\n")
    });
}

#[test]
fn an_existing_branch_is_checked_out() {
    run(Case {
        setup: |side| {
            side.git(&side.repo, &["checkout", "-q", "-b", "topic"]);
            side.git(
                &side.repo,
                &["commit", "-q", "--allow-empty", "-m", "topic"],
            );
            side.git(&side.repo, &["checkout", "-q", "main"]);
            side.git(&side.repo, &["config", "branch.topic.workmux-base", "main"]);
        },
        create: Create::Branch {
            name: "topic",
            base: None,
        },
        remove: Some(true),
        ..Case::new("existing-branch", "post_create: [one]\n")
    });
}

/// `old`, a branch without `packages/app`, where the config is.
fn without_app(side: &Side) {
    side.git(&side.repo, &["rm", "-q", "-r", "--cached", "packages/app"]);
    side.git(&side.repo, &["commit", "-q", "-m", "drop app"]);
    side.git(&side.repo, &["branch", "-q", "old", "HEAD"]);
    side.git(&side.repo, &["reset", "-q", "--hard", "HEAD~1"]);
    side.write("packages/app/.envrc", "app envrc\n");
}

#[test]
fn an_existing_branch_given_a_base() {
    run(Case {
        setup: |side| {
            side.git(&side.repo, &["branch", "-q", "topic"]);
        },
        create: Create::Branch {
            name: "topic",
            base: Some("origin/main"),
        },
        divergences: vec![Divergence::BaseOfExistingBranchRefused],
        ..Case::new("existing-branch-base", "")
    });
}

#[test]
fn a_directory_in_the_way() {
    run(Case {
        setup: |side| {
            let dir = side.root.join("repo__worktrees/feature-login");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("stray"), "build output\n").unwrap();
        },
        divergences: vec![Divergence::OccupiedPathRefused],
        ..Case::new("occupied-path", "")
    });
}

#[test]
fn a_config_dir_the_base_lacks() {
    let case = |name, config: &str| Case {
        tracked: vec![
            ("packages/app/.workmux.yaml", config.to_owned()),
            ("packages/app/package.json", "{}\n".into()),
        ],
        setup: without_app,
        start: "packages/app",
        create: Create::Branch {
            name: "feature/Login",
            base: Some("old"),
        },
        ..Case::new(name, "")
    };
    // Hooks alone run at the worktree's root.
    run(case("config-dir-missing-hooks", "post_create: [one]\n"));
    run(Case {
        check: |phase, o| {
            if phase == "add" {
                let copied = &o.files["repo__worktrees/feature-login/.envrc"];
                assert_eq!(copied.as_deref(), Some("0 app envrc\n"));
            }
        },
        ..case(
            "config-dir-missing-files",
            "files:\n  copy: [.envrc]\npost_create: [one]\n",
        )
    });
}

// Hooks that fail.

/// The worktree's branch has hooks of its own, as a pull request's could.
#[test]
fn removal_hooks_come_from_the_main_worktree() {
    run(Case {
        setup: |side| {
            side.git(&side.repo, &["checkout", "-q", "-b", "topic"]);
            side.write(".workmux.yaml", "pre_remove: [theirs]\n");
            side.write(".chasm.yaml", "worktree: {hooks: {pre_remove: [theirs]}}");
            side.git(&side.repo, &["commit", "-q", "-am", "their hooks"]);
            side.git(&side.repo, &["checkout", "-q", "main"]);
        },
        create: Create::Branch {
            name: "topic",
            base: None,
        },
        check: |phase, o| {
            assert!(
                phase == "add" || (ran(o, "ours") && !ran(o, "theirs")),
                "{o:#?}"
            );
        },
        ..Case::new("removal-hooks-source", "pre_remove: [ours]\n")
    });
}

#[test]
fn a_failing_post_create_hook() {
    run(Case {
        divergences: vec![Divergence::SetupKept],
        ..Case::new(
            "post-create-fails",
            "post_create: [one, 'two FAIL_HOOK', three]\n",
        )
    });
}

#[test]
fn a_failing_pre_remove_hook() {
    run(Case {
        remove_fails: true,
        check: |phase, o| assert!(phase == "add" || !ran(o, "three"), "{o:#?}"),
        ..Case::new(
            "pre-remove-fails",
            "pre_remove: [one, 'two FAIL_HOOK', three]\n",
        )
    });
}

// Pull requests, through a fake gh.

/// acme/widget gets branch `feature` and pull request 7 for `head_ref`
/// of `owner`'s fork (or of acme itself), as GitHub keeps them.
fn pull_request(side: &Side, owner: &str, head_ref: &str) {
    let forge = side.root.join("forge");
    let head_repo = forge.join(format!("{owner}/widget.git"));
    if owner != "acme" {
        fs::create_dir_all(head_repo.parent().unwrap()).unwrap();
        side.git(
            &side.root,
            &[
                "clone",
                "-q",
                "--bare",
                forge.join("acme/widget.git").to_str().unwrap(),
                head_repo.to_str().unwrap(),
            ],
        );
    }
    let work = side.root.join("tmp/pr");
    side.git(
        &side.root,
        &[
            "clone",
            "-q",
            head_repo.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    side.git(&work, &["checkout", "-q", "-B", head_ref]);
    side.git(&work, &["commit", "-q", "--allow-empty", "-m", "pr"]);
    side.git(
        &work,
        &["push", "-q", "origin", &format!("HEAD:{head_ref}")],
    );
    side.git(
        &work,
        &[
            "push",
            "-q",
            forge.join("acme/widget.git").to_str().unwrap(),
            "HEAD:refs/pull/7/head",
        ],
    );
    fs::remove_dir_all(&work).unwrap();
    let gh = side.root.join("gh");
    fs::write(
        gh.join("view-7.json"),
        format!(
            r#"{{"headRefName":"{head_ref}","baseRefName":"main","headRepositoryOwner":{{"login":"{owner}"}},"state":"OPEN","isDraft":false,"title":"PR 7","author":{{"login":"{owner}"}}}}"#
        ),
    )
    .unwrap();
    fs::write(
        gh.join("graphql-7.json"),
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"number":7,"title":"PR 7","state":"OPEN","baseRefName":"main","headRefName":"{head_ref}","headRepository":{{"name":"widget","owner":{{"login":"{owner}"}}}}}}}}}}}}"#
        ),
    )
    .unwrap();
}

#[test]
fn a_pull_request_from_the_same_repository() {
    run(Case {
        setup: |side| pull_request(side, "acme", "feature"),
        create: Create::Pr(7),
        remove: Some(true),
        divergences: vec![Divergence::PushRemote {
            branch: "feature",
            remote: "origin",
        }],
        ..Case::new("pr-same-repo", "post_create: [one]\n")
    });
}

/// A new commit in `path`, pushed with a plain `git push` under
/// `push.default` `mode`: whether git took it, and whether `owner`'s
/// `head_ref` in the forge has it.
fn plain_push(side: &Side, path: &Path, mode: &str, owner: &str, head_ref: &str) -> (bool, bool) {
    side.git(path, &["commit", "-q", "--allow-empty", "-m", "review fix"]);
    let pushed = side
        .command(&side.root.join("bin/git"), path)
        .args(["-c", &format!("push.default={mode}"), "push", "-q"])
        .output()
        .unwrap();
    let bare = side.root.join(format!("forge/{owner}/widget.git"));
    let head = side.git(&bare, &["rev-parse", head_ref]);
    let ours = side.git(path, &["rev-parse", "HEAD"]);
    (pushed.status.success(), head == ours)
}

/// The branches of `owner`'s repository in the forge.
fn forge_branches(side: &Side, owner: &str) -> String {
    side.git(
        &side.root.join(format!("forge/{owner}/widget.git")),
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
}

/// Plain pushes and a plain pull in both sides' checkouts of alice's
/// `head_ref`: chasm's reach it whatever `push.default` the user has,
/// workmux's only under `upstream`, and neither adds a branch to the fork.
fn plain_pushes(made: &Made, head_ref: &str) {
    let (side, path) = &made.chasm;
    let branches = forge_branches(side, "alice");
    for user in [None, Some("simple"), Some("current"), Some("matching")] {
        let global = side.root.join("home/push.gitconfig");
        let text = user.map(|mode| format!("[push]\n\tdefault = {mode}\n"));
        fs::write(&global, text.unwrap_or_default()).unwrap();
        side.git(path, &["commit", "-q", "--allow-empty", "-m", "review fix"]);
        let pushed = side
            .command(&side.root.join("bin/git"), path)
            .env("GIT_CONFIG_GLOBAL", &global)
            .args(["push", "-q"])
            .output()
            .unwrap();
        assert!(
            pushed.status.success(),
            "{user:?}: {}",
            String::from_utf8_lossy(&pushed.stderr)
        );
        let bare = side.root.join("forge/alice/widget.git");
        assert_eq!(
            side.git(&bare, &["rev-parse", head_ref]),
            side.git(path, &["rev-parse", "HEAD"]),
            "{user:?}"
        );
        assert_eq!(forge_branches(side, "alice"), branches, "{user:?}");
        // The main worktree's pushes are as the user has them.
        let main = side
            .command(&side.root.join("bin/git"), &side.repo)
            .env("GIT_CONFIG_GLOBAL", &global)
            .args(["config", "--get", "push.default"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&main.stdout).trim(),
            user.unwrap_or_default()
        );
    }
    let head = side.git(path, &["rev-parse", "HEAD"]);
    side.git(path, &["reset", "-q", "--hard", "HEAD~1"]);
    let pulled = side
        .command(&side.root.join("bin/git"), path)
        .args(["pull", "-q", "--ff-only"])
        .output()
        .unwrap();
    assert!(
        pulled.status.success(),
        "{}",
        String::from_utf8_lossy(&pulled.stderr)
    );
    assert_eq!(side.git(path, &["rev-parse", "HEAD"]), head);

    let (side, path) = &made.workmux;
    let branches = forge_branches(side, "alice");
    assert_eq!(
        plain_push(side, path, "simple", "alice", head_ref),
        (false, false)
    );
    assert_eq!(
        plain_push(side, path, "upstream", "alice", head_ref),
        (true, true)
    );
    assert_eq!(forge_branches(side, "alice"), branches);
}

fn fork_case(
    name: &'static str,
    setup: fn(&Side),
    workmux: &'static str,
    chasm: &'static str,
) -> Case {
    Case {
        setup,
        create: Create::Pr(7),
        remove: None,
        divergences: vec![
            Divergence::ForkBranchName { workmux, chasm },
            Divergence::PushRemote {
                branch: chasm,
                remote: "fork-alice",
            },
            Divergence::PushUpstream { branch: chasm },
        ],
        ..Case::new(name, "")
    }
}

#[test]
fn a_fork_pull_request_branch_takes_a_plain_push() {
    if let Some(made) = run(fork_case(
        "pr-fork-push",
        |side| pull_request(side, "alice", "feature"),
        "alice-feature",
        "pr-7-feature",
    )) {
        plain_pushes(&made, "feature");
    }
}

#[test]
fn a_forks_default_branch_takes_a_plain_push() {
    if let Some(made) = run(fork_case(
        "pr-fork-main-push",
        |side| pull_request(side, "alice", "main"),
        "alice-main",
        "pr-7-main",
    )) {
        plain_pushes(&made, "main");
    }
}

/// Removing a fork's checkout takes its config with its branch, or leaves
/// both.
#[test]
fn a_removed_fork_checkout_leaves_no_config() {
    for (name, keep) in [("pr-fork-remove", false), ("pr-fork-keep", true)] {
        run(Case {
            remove: Some(keep),
            ..fork_case(
                name,
                |side| pull_request(side, "alice", "feature"),
                "alice-feature",
                "pr-7-feature",
            )
        });
    }
}
