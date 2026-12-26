//! Which snapshots of removed worktrees hold nothing their project's base
//! branch lacks: no uncommitted changes, and only commits the base has.
//!
//! The base has a commit if it is an ancestor of it, or if a commit of its
//! own makes the same change, as `git cherry` compares them. One git
//! process answers for all snapshots at a time. Two commits that take the
//! same files between the same blobs make the same change, which reading
//! trees alone tells. Text is diffed only where a base commit touches the
//! same files the same way but from other contents.
//!
//! What can't be decided counts as not on the base: a merge commit, a
//! missing object, or a change not compared by the deadline.

use std::collections::{HashMap, HashSet};
use std::io::{Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use chasm_catalog::{Project, Tools, proc::Run};

use crate::snapshot::Snapshot;
use crate::{config, create, git};

/// The base's newest commits compared by their change.
const BASE_COMMITS: usize = 5000;
/// Output kept of a git command. More counts as a failure.
const OUTPUT_CAP: usize = 64 << 20;
/// Processes diffing text at once.
const DIFFS: usize = 6;

#[derive(Debug)]
pub struct Landed {
    /// The base branch, without its remote.
    pub base: String,
    /// The refs of the snapshots with nothing that isn't on it.
    pub references: HashSet<String>,
}

/// Those of `snapshots` that hold nothing `project`'s base branch lacks,
/// there or on `origin`. `None` when it has no base branch.
pub fn landed(
    tools: &Tools,
    project: &Project,
    snapshots: &[Snapshot],
    deadline: Instant,
) -> Result<Option<Landed>, String> {
    let git = Git {
        tools,
        dir: &project.root,
        deadline,
    };
    let Some((base, tips)) = git.base()? else {
        return Ok(None);
    };
    let clean = git.clean(snapshots)?;
    let heads: HashSet<&str> = clean.iter().map(|(_, head)| *head).collect();
    let beyond = git.beyond(&heads, &tips)?;
    let mut done: HashSet<&str> = (heads.iter().copied())
        .filter(|head| !beyond.contains_key(*head))
        .collect();
    // Without the comparison, only ancestors are known to be on the base.
    match git.same_changes(&heads, &beyond, &tips) {
        Ok(same) => done.extend(same),
        Err(e) => eprintln!("chasmd: cannot compare removed worktrees with {base}: {e}"),
    }
    Ok(Some(Landed {
        base,
        references: (clean.iter())
            .filter(|(_, head)| done.contains(head))
            .map(|(s, _)| s.reference.clone())
            .collect(),
    }))
}

/// Commits the base doesn't reach, with their parents.
type Beyond = HashMap<String, Vec<String>>;

pub(crate) struct Git<'a> {
    pub(crate) tools: &'a Tools,
    pub(crate) dir: &'a Path,
    pub(crate) deadline: Instant,
}

impl Git<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = git::command(self.tools, self.dir);
        cmd.env("GIT_NO_LAZY_FETCH", "1")
            .args(["-c", "core.quotePath=true"])
            .args(args);
        cmd
    }

    /// git's output given `lines` on its stdin.
    pub(crate) fn fed(&self, args: &[&str], lines: &[String]) -> Result<String, String> {
        let mut cmd = self.command(args);
        cmd.stdin(input(lines)?);
        self.output(&mut cmd, args[0])
    }

    fn output(&self, cmd: &mut Command, what: &str) -> Result<String, String> {
        let failed = |e: std::io::Error| format!("cannot run git {what}: {e}");
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!("git {what} had no time left"));
        }
        let mut run = Run::spawn(cmd, OUTPUT_CAP).map_err(failed)?;
        let status =
            (run.wait(left).map_err(failed)?).ok_or_else(|| format!("git {what} took too long"))?;
        if !status.success() {
            return Err(format!("git {what} failed: {}", run.log().text.trim()));
        }
        if run.stdout_truncated || !run.stdout_eof {
            return Err(format!("git {what} said too much"));
        }
        Ok(String::from_utf8_lossy(&run.stdout).into_owned())
    }

    /// The base branch's name and its commits, here and on `origin`.
    fn base(&self) -> Result<Option<(String, Vec<String>)>, String> {
        let config = config::landing(self.tools, self.dir)?;
        let name = match config.base_branch.as_deref() {
            Some(base) if base != "auto" => base.to_owned(),
            _ => match create::main_branch_by(self.tools, self.dir, &config, Some(self.deadline)) {
                Ok(main) => main,
                Err(_) => return Ok(None),
            },
        };
        let name = name.strip_prefix("origin/").unwrap_or(&name);
        let out = self.fed(
            &[
                "for-each-ref",
                "--format=%(objectname)",
                &format!("refs/heads/{name}"),
                &format!("refs/remotes/origin/{name}"),
            ],
            &[],
        )?;
        let tips: Vec<String> = out.lines().map(str::to_owned).collect();
        Ok((!tips.is_empty()).then(|| (name.to_owned(), tips)))
    }

    /// The snapshots whose files and index are as in their HEAD, with it.
    fn clean<'s>(&self, snapshots: &'s [Snapshot]) -> Result<Vec<(&'s Snapshot, &'s str)>, String> {
        let with_head: Vec<(&Snapshot, &str)> = (snapshots.iter())
            .filter_map(|s| Some((s, s.head.as_deref()?)))
            // It is read from a commit message, and goes to git as an ID.
            .filter(|(_, head)| head.len() >= 40 && head.bytes().all(|b| b.is_ascii_hexdigit()))
            .collect();
        let asked: Vec<String> = (with_head.iter())
            .map(|(_, head)| format!("{head}^{{tree}}"))
            .collect();
        let out = self.fed(
            &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
            &asked,
        )?;
        let trees: Vec<&str> = out.lines().collect();
        if trees.len() != with_head.len() {
            return Err("git cat-file answered something else".into());
        }
        Ok((with_head.into_iter().zip(trees))
            .filter(|((s, _), tree)| {
                tree.strip_suffix(" tree")
                    .is_some_and(|tree| tree == s.work_tree && tree == s.index_tree)
            })
            .map(|(found, _)| found)
            .collect())
    }

    /// The commits of `heads` that no tip reaches.
    fn beyond(&self, heads: &HashSet<&str>, tips: &[String]) -> Result<Beyond, String> {
        let mut revs: Vec<String> = heads.iter().map(|h| (*h).to_owned()).collect();
        revs.extend(tips.iter().map(|t| format!("^{t}")));
        let out = self.fed(&["rev-list", "--parents", "--stdin"], &revs)?;
        Ok((out.lines())
            .filter_map(|line| {
                let mut ids = line.split(' ').map(str::to_owned);
                Some((ids.next()?, ids.collect()))
            })
            .collect())
    }

    /// The base's commits since the oldest place a commit of `beyond` left
    /// it, but merges, which make no change of their own.
    fn base_commits(&self, beyond: &Beyond, tips: &[String]) -> Result<Vec<String>, String> {
        let left: HashSet<&str> = (beyond.values().flatten())
            .filter(|parent| !beyond.contains_key(*parent))
            .map(String::as_str)
            .collect();
        let left: Vec<&str> = left.into_iter().collect();
        let mut fork: Option<String> = Some(tips[0].clone());
        // A few at a time, as a command line has a limit.
        for some in left.chunks(200) {
            let Some(so_far) = fork else { break };
            let mut args = vec!["merge-base", "--octopus", so_far.as_str()];
            args.extend(some);
            // It fails if they share no commit.
            let found = self.fed(&args, &[]).ok();
            fork = found.map(|out| out.trim().to_owned());
        }
        let mut revs = tips.to_vec();
        revs.extend(fork.map(|fork| format!("^{fork}")));
        let count = format!("--max-count={BASE_COMMITS}");
        let out = self.fed(&["rev-list", "--no-merges", &count, "--stdin"], &revs)?;
        Ok(out.lines().map(str::to_owned).collect())
    }

    /// The heads whose every commit beyond the base makes a change the base
    /// has too.
    fn same_changes<'h>(
        &self,
        heads: &HashSet<&'h str>,
        beyond: &Beyond,
        tips: &[String],
    ) -> Result<Vec<&'h str>, String> {
        if beyond.is_empty() {
            return Ok(Vec::new());
        }
        let on_base = self.base_commits(beyond, tips)?;
        let single: Vec<String> = (beyond.iter())
            .filter(|(_, parents)| parents.len() < 2)
            .map(|(commit, _)| commit.clone())
            .collect();
        let (base, own) = std::thread::scope(|scope| {
            let base = scope.spawn(|| self.changes(&on_base));
            let own = self.changes(&single);
            (base.join(), own)
        });
        let base = base.map_err(|_| "reading the base's changes panicked")??;
        let own = own?;
        let exact: HashSet<&str> = base.values().map(|c| c.exact.as_str()).collect();
        let files: HashSet<&str> = base.values().map(|c| c.files.as_str()).collect();
        // Whether the base has a commit's change; `None` until its text is
        // compared.
        let mut has: HashMap<&str, Option<bool>> = (beyond.keys())
            .map(|commit| {
                let known = match own.get(commit) {
                    Some(c) if c.exact.is_empty() || exact.contains(c.exact.as_str()) => Some(true),
                    Some(c) if files.contains(c.files.as_str()) => None,
                    _ => Some(false),
                };
                (commit.as_str(), known)
            })
            .collect();
        let open: Vec<(&'h str, Vec<&str>)> = (heads.iter())
            .filter(|head| beyond.contains_key(**head))
            .map(|head| (*head, own_commits(head, beyond)))
            .filter(|(_, commits)| commits.iter().all(|c| has[c] != Some(false)))
            .collect();
        let unsure: HashSet<&str> = (open.iter())
            .flat_map(|(_, commits)| commits.iter().copied())
            .filter(|c| has[c].is_none())
            .collect();
        let wanted: HashSet<&str> = unsure.iter().map(|c| own[*c].files.as_str()).collect();
        let candidates: Vec<&str> = (base.iter())
            .filter(|(_, c)| wanted.contains(c.files.as_str()))
            .map(|(commit, _)| commit.as_str())
            .collect();
        let compared: Vec<&str> = unsure.iter().chain(&candidates).copied().collect();
        let patches = self.patch_ids(&compared)?;
        let on_base: HashSet<&String> = (candidates.iter())
            .filter_map(|commit| patches.get(*commit))
            .collect();
        for commit in unsure {
            let same = (patches.get(commit)).is_some_and(|patch| on_base.contains(patch));
            has.insert(commit, Some(same));
        }
        Ok((open.into_iter())
            .filter(|(_, commits)| commits.iter().all(|c| has[c] == Some(true)))
            .map(|(head, _)| head)
            .collect())
    }

    /// What each of `commits` does to which files, from its trees alone.
    fn changes(&self, commits: &[String]) -> Result<HashMap<String, Change>, String> {
        let args = [
            "diff-tree",
            "--stdin",
            "-r",
            "--root",
            "--raw",
            "--no-abbrev",
            "--no-renames",
        ];
        let out = self.fed(&args, commits)?;
        let mut changes: HashMap<String, Change> = HashMap::new();
        let mut commit = None;
        for line in out.lines() {
            if !line.starts_with(':') {
                commit = Some(changes.entry(line.to_owned()).or_default());
                continue;
            }
            // `:<mode> <mode> <blob> <blob> <status>\t<path>`
            let (Some(change), Some((what, path))) = (commit.as_mut(), line.split_once('\t'))
            else {
                return Err("git diff-tree answered something else".into());
            };
            let fields: Vec<&str> = what.split(' ').collect();
            let [from, to, _, _, status] = fields[..] else {
                return Err("git diff-tree answered something else".into());
            };
            change.exact.push_str(line);
            change.exact.push('\n');
            (change.files).push_str(&format!("{from} {to} {status} {path}\n"));
        }
        // A commit that changes nothing has no line of its own.
        for commit in commits {
            changes.entry(commit.clone()).or_default();
        }
        Ok(changes)
    }

    /// The patch ID of each of `commits` that has one.
    fn patch_ids(&self, commits: &[&str]) -> Result<HashMap<String, String>, String> {
        if commits.is_empty() {
            return Ok(HashMap::new());
        }
        let each = commits.len().div_ceil(DIFFS);
        std::thread::scope(|scope| {
            let parts: Vec<_> = (commits.chunks(each))
                .map(|part| scope.spawn(|| self.patch_ids_of(part)))
                .collect();
            let mut all = HashMap::new();
            for part in parts {
                all.extend(part.join().map_err(|_| "comparing changes panicked")??);
            }
            Ok(all)
        })
    }

    fn patch_ids_of(&self, commits: &[&str]) -> Result<HashMap<String, String>, String> {
        let lines: Vec<String> = commits.iter().map(|c| (*c).to_owned()).collect();
        let mut diff = self.command(&[
            "diff-tree",
            "--stdin",
            "-r",
            "--root",
            "-p",
            "--full-index",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--submodule=short",
        ]);
        diff.stdin(input(&lines)?)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let failed = |e: std::io::Error| format!("cannot run git diff-tree: {e}");
        let mut diff = chasm_core::spawn::spawn(&mut diff).map_err(failed)?;
        let out = {
            let mut ids = self.command(&["patch-id", "--stable"]);
            ids.stdin(diff.stdout.take().expect("piped"));
            self.output(&mut ids, "patch-id")
        };
        if out.is_err() {
            let _ = diff.kill();
        }
        let status = diff.wait().map_err(failed)?;
        let out = out?;
        if !status.success() {
            return Err(format!("git diff-tree failed ({status})"));
        }
        Ok((out.lines())
            .filter_map(|line| {
                let (patch, commit) = line.split_once(' ')?;
                Some((commit.to_owned(), patch.to_owned()))
            })
            .collect())
    }
}

/// What a commit does to its files.
#[derive(Default)]
struct Change {
    /// Each file with its blobs before and after.
    exact: String,
    /// Each file and what happens to it, whatever is in it.
    files: String,
}

/// `head` and the commits below it that are in `beyond`.
fn own_commits<'b>(head: &str, beyond: &'b Beyond) -> Vec<&'b str> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut next: Vec<&str> = vec![head];
    let mut commits = Vec::new();
    while let Some(commit) = next.pop() {
        if let Some((commit, parents)) = beyond.get_key_value(commit)
            && seen.insert(commit)
        {
            commits.push(commit.as_str());
            next.extend(parents.iter().map(String::as_str));
        }
    }
    commits
}

/// `lines` as a command's stdin, through a file: git may write more than a
/// pipe holds before it has read everything.
fn input(lines: &[String]) -> Result<Stdio, String> {
    let write = || {
        let mut file = tempfile::tempfile()?;
        for line in lines {
            writeln!(file, "{line}")?;
        }
        file.rewind()?;
        Ok(file.into())
    };
    write().map_err(|e: std::io::Error| format!("cannot write git's input: {e}"))
}
