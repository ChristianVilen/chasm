//! A worktree's commits as its history shows them: its own and its base's,
//! where its branch is pushed, the files that would conflict with its base,
//! and a stopped rebase.
//!
//! Nothing here touches a worktree's files or index, or the repository's
//! objects. Commits follow first parents where a list must be one line of
//! them ([`Range`]), so a merge commit stands for what it merged.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use chasm_catalog::{Project, Tools};

use crate::{checkpoint, git};

/// Characters of a commit's subject and author kept.
const LINE_CHARS: usize = 500;
/// Characters of a commit's body kept.
pub const BODY_CHARS: usize = 4000;
/// Reflog entries read for commits a branch had.
const REFLOG_READ: &str = "2000";
/// Commits [`Graph`] reads.
const GRAPH_READ: usize = 20_000;
/// Most commits [`rebase_conflicts`] simulates commit-by-commit.
const MAX_DRY_REBASE_COMMITS: usize = 64;
/// Bytes of a file searched for conflict markers.
const MARKER_READ: u64 = 4 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub oid: String,
    pub parents: Vec<String>,
    pub author: String,
    /// When it was first made, which a rebase or an amend keeps.
    pub authored_ms: i64,
    pub committed_ms: i64,
    pub subject: String,
    /// The message below the subject, at most [`BODY_CHARS`].
    pub body: String,
    pub body_cut: bool,
}

/// git reading `dir`'s commits, never fetching what a partial clone lacks.
fn reader(tools: &Tools, dir: &Path) -> std::process::Command {
    let mut cmd = git::command(tools, dir);
    cmd.env("GIT_NO_LAZY_FETCH", "1");
    cmd
}

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_owned()
}

/// `text` cut to `max` characters, and whether it was.
fn cut(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((at, _)) => (text[..at].to_owned(), true),
        None => (text.to_owned(), false),
    }
}

/// Up to `limit` of the commits `revs` (revisions and options of `git
/// log`) name, newest first.
pub fn commits(
    tools: &Tools,
    dir: &Path,
    revs: &[&str],
    limit: usize,
    deadline: Option<Instant>,
) -> Result<Vec<Commit>, git::Error> {
    let limit = format!("-n{limit}");
    let mut args = vec![
        "log",
        "-z",
        "--no-color",
        "--no-show-signature",
        "--format=%H%x00%P%x00%an%x00%at%x00%ct%x00%s%x00%b",
        &limit,
    ];
    args.extend(revs);
    args.push("--");
    let out = git::run_with_by(reader(tools, dir), args, deadline)?;
    let fields: Vec<_> = out
        .split(|&b| b == 0)
        .map(String::from_utf8_lossy)
        .collect();
    let ms = |s: &str| s.trim().parse::<i64>().unwrap_or(0).saturating_mul(1000);
    Ok(fields
        .as_chunks::<7>()
        .0
        .iter()
        .map(|f| {
            let (body, body_cut) = cut(f[6].trim_end(), BODY_CHARS);
            Commit {
                oid: f[0].trim().to_owned(),
                parents: f[1].split_whitespace().map(str::to_owned).collect(),
                author: cut(&f[2], LINE_CHARS).0,
                authored_ms: ms(&f[3]),
                committed_ms: ms(&f[4]),
                subject: cut(&f[5], LINE_CHARS).0,
                body,
                body_cut,
            }
        })
        .collect())
}

/// The commits `oids` as they are, in that order. Ones that are gone fail
/// the read.
pub fn named(
    tools: &Tools,
    dir: &Path,
    oids: &[String],
    deadline: Option<Instant>,
) -> Result<Vec<Commit>, git::Error> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let mut revs = vec!["--no-walk=unsorted"];
    revs.extend(oids.iter().map(String::as_str));
    commits(tools, dir, &revs, oids.len(), deadline)
}

/// The commits `hashes` name, each short or full and in lowercase, whether
/// or not a branch has them: `None` for one that is no commit here, one
/// that several commits' hashes start with, and one that names something
/// else, such as an annotated tag.
pub fn lookup(
    tools: &Tools,
    dir: &Path,
    hashes: &[String],
    deadline: Instant,
) -> Result<Vec<Option<Commit>>, git::Error> {
    let revs: Vec<String> = hashes.iter().map(|h| format!("{h}^{{commit}}")).collect();
    let git = crate::landed::Git {
        tools,
        dir,
        deadline,
    };
    let out = git.fed(&["cat-file", "--batch-check=%(objectname)"], &revs)?;
    let mut lines = out.lines();
    // A branch or a tag may be called what a hash looks like, and a tag's
    // hash leads to its commit's.
    let oids: Vec<Option<&str>> = (hashes.iter())
        .map(|hash| lines.next().filter(|line| line.starts_with(hash.as_str())))
        .map(|line| line.filter(|line| line.bytes().all(|b| b.is_ascii_hexdigit())))
        .collect();
    let mut found: Vec<String> = oids.iter().flatten().map(|&o| o.to_owned()).collect();
    found.sort_unstable();
    found.dedup();
    let commits: HashMap<String, Commit> = (named(tools, dir, &found, Some(deadline))?.into_iter())
        .map(|c| (c.oid.clone(), c))
        .collect();
    Ok((oids.iter())
        .map(|oid| commits.get((*oid)?).cloned())
        .collect())
}

/// Commits by first parents, newest first, and how many there are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Range {
    pub commits: Vec<Commit>,
    pub total: u64,
}

/// The commits of `head` by first parents that none of `without` has, at
/// most `limit` of them listed.
pub fn range(
    tools: &Tools,
    dir: &Path,
    head: &str,
    without: &[&str],
    limit: usize,
    deadline: Option<Instant>,
) -> Result<Range, git::Error> {
    let without: Vec<String> = without.iter().map(|w| format!("^{w}")).collect();
    let mut revs = vec!["--first-parent", head];
    revs.extend(without.iter().map(String::as_str));
    let mut commits = commits(tools, dir, &revs, limit + 1, deadline)?;
    let total = if commits.len() > limit {
        commits.truncate(limit);
        count(tools, dir, &revs, deadline)?
    } else {
        commits.len() as u64
    };
    Ok(Range { commits, total })
}

fn count(
    tools: &Tools,
    dir: &Path,
    revs: &[&str],
    deadline: Option<Instant>,
) -> Result<u64, git::Error> {
    let args = ["rev-list", "--count"].iter().chain(revs);
    let out = text(&git::run_with_by(reader(tools, dir), args, deadline)?);
    out.parse()
        .map_err(|_| git::Error::from(format!("rev-list printed {out:?}")))
}

/// The commit `rev` names, if it is here.
pub fn commit(
    tools: &Tools,
    dir: &Path,
    rev: &str,
    deadline: Option<Instant>,
) -> Result<Option<String>, git::Error> {
    let rev = format!("{rev}^{{commit}}");
    maybe(
        reader(tools, dir),
        &["rev-parse", "--verify", "--quiet", &rev],
        deadline,
    )
}

/// The latest commit `head` shares with any of `others`; `None` if it
/// shares none.
pub fn fork(
    tools: &Tools,
    dir: &Path,
    head: &str,
    others: &[&str],
    deadline: Option<Instant>,
) -> Result<Option<String>, git::Error> {
    let args = [&["merge-base", head], others].concat();
    maybe(reader(tools, dir), &args, deadline)
}

/// Every latest commit `head` shares with any of `others`, one a line;
/// `None` if it shares none.
pub fn forks(
    tools: &Tools,
    dir: &Path,
    head: &str,
    others: &[&str],
    deadline: Option<Instant>,
) -> Result<Option<String>, git::Error> {
    let args = [&["merge-base", "--all", head], others].concat();
    maybe(reader(tools, dir), &args, deadline)
}

/// The commit after which `head`'s own commits start, where rebasing `head`
/// onto commit `onto` has to name it: `head` has commits of one of `theirs`
/// ([`chasm_catalog::upstream::not_own`]) that `onto` lacks. Git would take
/// them for `head`'s and make copies of them.
pub fn replay_from(
    tools: &Tools,
    dir: &Path,
    head: &str,
    onto: &str,
    theirs: &[String],
    deadline: Option<Instant>,
) -> Result<Option<String>, git::Error> {
    if theirs.is_empty() || has(tools, dir, head, onto, deadline)? {
        return Ok(None);
    }
    let bases: Vec<&str> = ([onto].into_iter())
        .chain(theirs.iter().map(String::as_str))
        .collect();
    let Some(from) = fork(tools, dir, head, &bases, deadline)? else {
        return Ok(None);
    };
    Ok((!has(tools, dir, onto, &from, deadline)?).then_some(from))
}

/// Whether `tip` is `commit` or has it among its ancestors.
pub fn has(
    tools: &Tools,
    dir: &Path,
    tip: &str,
    commit: &str,
    deadline: Option<Instant>,
) -> Result<bool, git::Error> {
    let args = ["merge-base", "--is-ancestor", commit, tip];
    Ok(maybe(reader(tools, dir), &args, deadline)?.is_some())
}

/// `cmd` with `args`: its trimmed stdout, or `None` when it exits 1.
fn maybe(
    mut cmd: std::process::Command,
    args: &[&str],
    deadline: Option<Instant>,
) -> Result<Option<String>, git::Error> {
    cmd.args(args);
    let out = git::output_by(&mut cmd, deadline)?;
    match out.status.code() {
        Some(0) => Ok(Some(text(&out.stdout))),
        Some(1) => Ok(None),
        _ => Err(git::Error::ended(git::failed(&cmd, &out), out.status)),
    }
}

/// The commits of `project` whose parents a shallow clone left out.
pub fn shallow(project: &Project) -> HashSet<String> {
    std::fs::read_to_string(project.git_dir.join("shallow"))
        .map(|s| s.lines().map(|l| l.trim().to_owned()).collect())
        .unwrap_or_default()
}

/// What some commits have among their ancestors.
#[derive(Debug, Default)]
pub struct Graph {
    parents: HashMap<String, Vec<String>>,
    complete: bool,
}

impl Graph {
    /// The ancestors of `tips` that `without` lacks. Tips that are gone
    /// are left out.
    pub fn read(
        tools: &Tools,
        dir: &Path,
        tips: &[String],
        without: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<Self, git::Error> {
        if tips.is_empty() {
            return Ok(Self {
                complete: true,
                ..Self::default()
            });
        }
        let limit = format!("-n{GRAPH_READ}");
        let without = without.map(|w| format!("^{w}"));
        let mut args = vec!["rev-list", "--parents", "--ignore-missing", &limit];
        args.extend(tips.iter().map(String::as_str));
        args.extend(without.as_deref());
        args.push("--");
        let out = git::run_with_by(reader(tools, dir), args, deadline)?;
        let parents: HashMap<_, _> = String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|line| {
                let mut oids = line.split_whitespace().map(str::to_owned);
                Some((oids.next()?, oids.collect()))
            })
            .collect();
        Ok(Self {
            complete: parents.len() < GRAPH_READ,
            parents,
        })
    }

    /// The commits read that `tip` has, itself included; `None` if not all
    /// of them were read.
    pub fn of(&self, tip: &str) -> Option<HashSet<&str>> {
        if !self.complete {
            return None;
        }
        let mut found = HashSet::new();
        let mut next: Vec<&str> = vec![tip];
        while let Some(oid) = next.pop() {
            if let Some((oid, parents)) = self.parents.get_key_value(oid)
                && found.insert(oid.as_str())
            {
                next.extend(parents.iter().map(String::as_str));
            }
        }
        Some(found)
    }
}

/// The remote branch a branch is pushed to, as last fetched or pushed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub remote: String,
    pub branch: String,
    pub commit: String,
    /// Commits HEAD has that it lacks, and it has that HEAD lacks.
    pub ahead: u64,
    pub behind: u64,
    /// The first of HEAD's commits by first parents it lacks: the rest it
    /// has.
    pub unpushed: u64,
    /// HEAD lacks commits of it that the branch had.
    pub rewritten: bool,
}

/// Where `branch` is pushed, against `head`: the remote branch of its name,
/// else its upstream unless that is `base`'s, which a branch made from a
/// remote's base tracks without ever being pushed there.
pub fn remote(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    base: Option<&str>,
    head: &str,
    deadline: Option<Instant>,
) -> Result<Option<Remote>, git::Error> {
    let local = format!("refs/heads/{branch}");
    let format = "--format=%(upstream)%00%(upstream:remotename)%00%(push:remotename)";
    let out = git::text_by(tools, dir, ["for-each-ref", format, &local], deadline)?;
    let mut fields = out.split('\0');
    let mut field = || fields.next().unwrap_or_default();
    let (upstream, tracked, pushed_to) = (field(), field(), field());
    // A local branch's remote is ".".
    let named = |remote: &str| (!remote.is_empty() && remote != ".").then(|| remote.to_owned());
    let upstream = named(tracked).and_then(|remote| {
        let of = upstream.strip_prefix(&format!("refs/remotes/{remote}/"))?;
        Some((remote, of.to_owned()))
    });
    let remote = (named(pushed_to).or(named(tracked))).unwrap_or_else(|| "origin".to_owned());
    let same_name = |(_, name): &(String, String)| name == branch;
    let candidates = [
        upstream.clone().filter(same_name),
        Some((remote, branch.to_owned())),
        upstream.filter(|(_, name)| Some(name.as_str()) != base),
    ];
    for (remote, name) in candidates.into_iter().flatten() {
        let tracking = format!("refs/remotes/{remote}/{name}");
        let Some(tip) = commit(tools, dir, &tracking, deadline)? else {
            continue;
        };
        let sides = format!("{tip}...{head}");
        let args = ["rev-list", "--left-right", "--count", &sides];
        let out = text(&git::run_with_by(reader(tools, dir), args, deadline)?);
        let mut sides = out.split_whitespace().map(|n| n.parse().unwrap_or(0));
        let (behind, ahead) = (sides.next().unwrap_or(0), sides.next().unwrap_or(0));
        let unpushed = match ahead {
            0 => 0,
            _ => {
                let without = format!("^{tip}");
                count(tools, dir, &["--first-parent", head, &without], deadline)?
            }
        };
        return Ok(Some(Remote {
            rewritten: behind > 0 && had(tools, dir, &local, &tip, deadline)?,
            remote,
            branch: name,
            commit: tip,
            ahead,
            behind,
            unpushed,
        }));
    }
    Ok(None)
}

/// Whether the ref `reference` was at `commit` before, by its reflog.
fn had(
    tools: &Tools,
    dir: &Path,
    reference: &str,
    commit: &str,
    deadline: Option<Instant>,
) -> Result<bool, git::Error> {
    let args = [
        "reflog",
        "show",
        "--no-show-signature",
        "--format=%H",
        "-n",
        REFLOG_READ,
        reference,
        "--",
    ];
    let out = git::run_with_by(reader(tools, dir), args, deadline)?;
    Ok(String::from_utf8_lossy(&out).lines().any(|l| l == commit))
}

/// A temporary object directory reading `project`'s objects via alternates,
/// so scratch trees never pollute the repository.
fn scratch_objects(project: &Project) -> Result<tempfile::TempDir, git::Error> {
    let io = |e: std::io::Error| git::Error::from(e.to_string());
    let scratch = tempfile::Builder::new()
        .prefix("chasm-merge-")
        .tempdir()
        .map_err(io)?;
    std::fs::create_dir(scratch.path().join("info")).map_err(io)?;
    let mut objects = project.git_dir.join("objects").into_os_string();
    objects.push("\n");
    let alternates = scratch.path().join("info/alternates");
    std::fs::write(alternates, objects.as_encoded_bytes()).map_err(io)?;
    Ok(scratch)
}

/// The files a merge of commits `ours` and `theirs` would leave in
/// conflict, by path, with what `theirs` changed counted from `from` where
/// given ([`replay_from`]). `None` if git can't tell: before Git 2.38, or for
/// commits that share none. What git writes to find out goes to a
/// directory of its own, not the repository.
pub fn conflicts(
    tools: &Tools,
    project: &Project,
    ours: &str,
    theirs: &str,
    from: Option<&str>,
    deadline: Option<Instant>,
) -> Result<Option<Vec<String>>, git::Error> {
    let scratch = scratch_objects(project)?;
    let mut cmd = reader(tools, &project.root);
    cmd.env("GIT_OBJECT_DIRECTORY", scratch.path()).args([
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
    ]);
    cmd.args(from.map(|from| format!("--merge-base={from}")));
    cmd.args([ours, theirs]);
    let out = git::output_by(&mut cmd, deadline)?;
    match out.status.code() {
        Some(0) => Ok(Some(Vec::new())),
        Some(1) => {
            // The merged tree, then the files.
            let mut files: Vec<String> = (out.stdout.split(|&b| b == 0).skip(1))
                .filter(|p| !p.is_empty())
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect();
            files.sort();
            files.dedup();
            Ok(Some(files))
        }
        // Its usage, as before Git 2.40 with `from`, or that the two share
        // no commit.
        Some(128 | 129) => Ok(None),
        _ => Err(git::Error::ended(git::failed(&cmd, &out), out.status)),
    }
}

/// The files rebasing `head`'s commits onto `onto` would leave in conflict
/// at the first conflicting commit, skipping patches already in `onto` just
/// as `git rebase` does (counting commits after `from` where given).
/// `None` if git cannot simulate it cleanly (merge commits in range, root
/// commit, too many commits, or Git before 2.40). Writes nothing to the
/// worktree or repository object store.
pub fn rebase_conflicts(
    tools: &Tools,
    project: &Project,
    onto: &str,
    head: &str,
    from: Option<&str>,
    deadline: Option<Instant>,
) -> Result<Option<Vec<String>>, git::Error> {
    let base = from.unwrap_or(onto);
    let merges = git::run_with_by(
        reader(tools, &project.root),
        [
            "rev-list",
            "--merges",
            "--max-count=1",
            "--not",
            base,
            "--not",
            "--end-of-options",
            head,
            "--",
        ],
        deadline,
    )?;
    if !text(&merges).is_empty() {
        return Ok(None);
    }

    let mut cherry = reader(tools, &project.root);
    cherry.args(["cherry", "--end-of-options", onto, head]);
    if let Some(from) = from {
        cherry.arg(from);
    }
    let out = git::output_by(&mut cherry, deadline)?;
    if !out.status.success() {
        return Ok(None);
    }
    let commits: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("+ ").map(str::trim))
        .filter(|oid| chasm_core::text::is_hex_oid(oid))
        .map(str::to_owned)
        .collect();
    if commits.is_empty() {
        return Ok(Some(Vec::new()));
    }
    if commits.len() > MAX_DRY_REBASE_COMMITS {
        return Ok(None);
    }

    let scratch = scratch_objects(project)?;
    let mut cur = onto.to_owned();
    for commit in &commits {
        let mut cmd = reader(tools, &project.root);
        cmd.env("GIT_OBJECT_DIRECTORY", scratch.path()).args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &format!("--merge-base={commit}^"),
            &cur,
            commit,
        ]);
        let out = git::output_by(&mut cmd, deadline)?;
        match out.status.code() {
            Some(0) => {
                let Some(tree) = out.stdout.split(|&b| b == 0).next() else {
                    return Ok(None);
                };
                let tree = String::from_utf8_lossy(tree).trim().to_owned();
                if !chasm_core::text::is_hex_oid(&tree) {
                    return Ok(None);
                }
                cur = tree;
            }
            Some(1) => {
                let mut files: Vec<String> = (out.stdout.split(|&b| b == 0).skip(1))
                    .filter(|p| !p.is_empty())
                    .map(|p| String::from_utf8_lossy(p).into_owned())
                    .collect();
                files.sort();
                files.dedup();
                if files.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(files));
            }
            Some(128 | 129) => return Ok(None),
            _ => return Err(git::Error::ended(git::failed(&cmd, &out), out.status)),
        }
    }
    Ok(Some(Vec::new()))
}

/// A rebase that stopped, or is running.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rebase {
    /// The branch being rebased; none for a detached HEAD.
    pub branch: Option<String>,
    pub onto: Option<String>,
    /// HEAD before it.
    pub before: Option<String>,
    /// The commit it stopped at; none between commits.
    pub commit: Option<String>,
    /// `commit` is HEAD, stopped at to be edited.
    pub applied: bool,
    /// Commits done before `commit`.
    pub done: usize,
    /// Commits left after it, the next first.
    pub todo: Vec<String>,
}

/// The rebase under way in the worktree at `dir`.
pub fn rebase(
    tools: &Tools,
    dir: &Path,
    deadline: Option<Instant>,
) -> Result<Option<Rebase>, git::Error> {
    let own = PathBuf::from(git::text_by(
        tools,
        dir,
        ["rev-parse", "--absolute-git-dir"],
        deadline,
    )?);
    Ok(merging(&own.join("rebase-merge")).or_else(|| applying(&own.join("rebase-apply"))))
}

/// The trimmed text of a rebase's file, if it has one.
fn field(state: &Path, name: &str) -> Option<String> {
    let text = std::fs::read(state.join(name)).ok()?;
    let text = self::text(&text);
    (!text.is_empty()).then_some(text)
}

fn begun(state: &Path) -> Rebase {
    Rebase {
        branch: field(state, "head-name")
            .and_then(|n| n.strip_prefix("refs/heads/").map(str::to_owned)),
        onto: field(state, "onto"),
        before: field(state, "orig-head"),
        ..Rebase::default()
    }
}

/// The state of git's default rebase, which keeps the steps done and left
/// as lists of commands.
fn merging(state: &Path) -> Option<Rebase> {
    if !state.is_dir() {
        return None;
    }
    let commit = field(state, "stopped-sha");
    let mut done = picks(&field(state, "done").unwrap_or_default());
    // The command it stopped at is the last one done.
    if commit.is_some() {
        done.pop();
    }
    Some(Rebase {
        applied: commit.is_some() && state.join("amend").exists(),
        commit,
        done: done.len(),
        todo: picks(&field(state, "git-rebase-todo").unwrap_or_default()),
        ..begun(state)
    })
}

/// The commits the commands of a rebase's list take up.
fn picks(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace().peekable();
            match words.next()? {
                "pick" | "p" | "reword" | "r" | "edit" | "e" | "squash" | "s" => {}
                "fixup" | "f" | "merge" | "m" => {
                    // `-C` or `-c`, before the commit whose message it takes.
                    words.next_if(|w| matches!(*w, "-C" | "-c"));
                }
                _ => return None,
            }
            let oid = words.next()?;
            let hex = oid.len() >= 4 && oid.bytes().all(|b| b.is_ascii_hexdigit());
            hex.then(|| oid.to_owned())
        })
        .collect()
}

/// The state of `git rebase --apply`, a numbered patch per commit. `git am`
/// keeps its own there too, marked `applying`.
fn applying(state: &Path) -> Option<Rebase> {
    if !state.is_dir() || state.join("applying").exists() {
        return None;
    }
    let number = |name| field(state, name)?.parse::<usize>().ok();
    let (next, last) = (number("next")?, number("last")?);
    let todo = (next + 1..=last)
        .filter_map(|n| {
            let mut line = String::new();
            let patch = std::fs::File::open(state.join(format!("{n:04}"))).ok()?;
            std::io::BufReader::new(patch.take(200))
                .read_line(&mut line)
                .ok()?;
            let oid = line.strip_prefix("From ")?.split(' ').next()?;
            Some(oid.to_owned())
        })
        .collect();
    Some(Rebase {
        commit: field(state, "original-commit"),
        done: next.saturating_sub(1),
        todo,
        ..begun(state)
    })
}

/// A file git counts in conflict, and whether its text still has conflict
/// markers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflicted {
    pub path: String,
    pub markers: bool,
}

/// The files in conflict in the worktree at `dir`, by path: the first
/// `limit`, and how many there are.
pub fn conflicted(
    tools: &Tools,
    dir: &Path,
    limit: usize,
    deadline: Option<Instant>,
) -> Result<(Vec<Conflicted>, usize), git::Error> {
    let mut paths = checkpoint::conflicted(tools, dir, deadline)?;
    paths.sort();
    paths.dedup();
    let total = paths.len();
    let listed = (paths.into_iter().take(limit))
        .map(|path| Conflicted {
            markers: marked(&dir.join(&path)),
            path,
        })
        .collect();
    Ok((listed, total))
}

fn marked(path: &Path) -> bool {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut text = Vec::new();
    if file.take(MARKER_READ).read_to_end(&mut text).is_err() {
        return false;
    }
    (text.split(|&b| b == b'\n')).any(|line| line.starts_with(b"<<<<<<< "))
}
