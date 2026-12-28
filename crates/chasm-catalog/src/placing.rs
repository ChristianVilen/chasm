//! Where lines of a pull request are in the files here.
//!
//! A thread's lines are numbered in the pull request's last commit, or an
//! earlier one it names, or for lines removed, in what that starts from. git's hunks from there to the
//! files here tell how far each line moved. A line is only told where that
//! leaves no doubt: git can't tell a block from its copy next to it, nor a
//! changed line from a new one, so a range a hunk touches, or that an
//! insertion or deletion could as well have been on the other side of, is
//! nowhere. The text is never searched for, as a copy looks like the
//! original.
//!
//! A file that isn't at its path is looked for among the renames git finds,
//! and its lines are carried from the one path to the other.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Instant;

use crate::Tools;
use crate::changes::{DIFF, End, content, exact, hunk_header, sections};
use crate::diff::{Live, git, git_capped, trim_newline};
use crate::github::threads::Lines;

/// git's output for the hunks of every file asked about.
const HUNKS_CAP: usize = 64 * 1024 * 1024;
/// How often files that change while they are read are read again.
const TRIES: usize = 3;

/// Lines to find.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The file's path in the pull request.
    pub path: String,
    /// None to find the file alone.
    pub lines: Option<Lines>,
}

/// Where a spot is here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The path of its file, among the files now, or for lines the pull
    /// request removed, in what the branch's changes start from. The path
    /// asked for if there is none.
    pub path: String,
    /// None for a file asked for alone.
    pub lines: Result<Option<Found>, Lost>,
}

/// Where lines are here: `first` to `last` of the content `blob`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub blob: String,
    pub first: u32,
    pub last: u32,
}

/// Why lines are nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// They changed, or can't be told from others.
    Changed,
    /// Their file isn't here.
    FileGone,
    /// The commit they are numbered in isn't in the repository.
    HeadMissing,
    /// What the pull request starts from isn't, or can't be told.
    BaseMissing,
}

/// The versions to look between.
#[derive(Clone, Copy, Debug)]
pub struct Versions<'a> {
    /// The pull request's last commit, and the last of the branch it is
    /// into.
    pub head: &'a str,
    pub base: &'a str,
    /// What the branch's changes start from here. They end at the files of
    /// the worktree now.
    pub from: &'a str,
}

/// Whether the repository at `dir` has `commit`.
pub fn has(tools: &Tools, dir: &Path, commit: &str, deadline: Instant) -> bool {
    let commit = format!("{commit}^{{commit}}");
    git(tools, dir, &["cat-file", "-e", &commit], &[], deadline).is_ok()
}

/// Where each of `spots` is in the worktree at `dir`, in their order.
pub fn place(
    tools: &Tools,
    dir: &Path,
    versions: Versions,
    spots: &[Spot],
    deadline: Instant,
) -> Result<Vec<Placed>, String> {
    // The side a spot is on and the commit it is numbered in.
    let of = |spot: &Spot| {
        let lines = spot.lines.as_ref();
        let commit = lines.and_then(|l| l.commit.clone());
        let commit = commit.unwrap_or_else(|| versions.head.to_owned());
        (lines.is_some_and(|l| l.old), commit)
    };
    let mut all: BTreeMap<(bool, String), Files> =
        spots.iter().map(|s| (of(s), Files::new())).collect();
    for (key, files) in &mut all {
        let (side, head) = (key.0, key.1.as_str());
        let paths: BTreeSet<&str> = (spots.iter().filter(|s| of(s) == *key))
            .map(|s| s.path.as_str())
            .collect();
        let lost = |why: Lost| {
            let lost = |p: &str| (p.to_owned(), (p.to_owned(), Err(why)));
            paths.iter().copied().map(lost).collect()
        };
        if !has(tools, dir, head, deadline) {
            *files = lost(Lost::HeadMissing);
            continue;
        }
        if !side {
            let lines: BTreeSet<&str> =
                (spots.iter().filter(|s| s.lines.is_some() && of(s) == *key))
                    .map(|s| s.path.as_str())
                    .collect();
            let paths: Vec<_> = (paths.iter())
                .map(|p| (*p, (*p).to_owned(), lines.contains(p)))
                .collect();
            let missing = Lost::HeadMissing;
            *files = compare(tools, dir, head, &End::Live, &paths, missing, deadline)?;
            continue;
        }
        // What the branch starts from here can be older than what the pull
        // request does, and its lines others. No other commit stands in for
        // the one that tells.
        let args = ["merge-base", versions.base, head];
        let start = has(tools, dir, versions.base, deadline)
            .then(|| git(tools, dir, &args, &[], deadline))
            .and_then(Result::ok);
        let Some(start) = start else {
            *files = lost(Lost::BaseMissing);
            continue;
        };
        let start = String::from_utf8_lossy(trim_newline(&start)).into_owned();
        // GitHub names lines a rename removed by the file's new path.
        let there = ids_in(tools, dir, &start, &paths, deadline)?;
        let named = match paths.iter().all(|p| there.contains_key(*p)) {
            true => HashMap::new(),
            false => {
                let head = End::Tree(head.to_owned());
                let renamed = renames(tools, dir, &start, &head, deadline)?;
                renamed.into_iter().map(|(old, new)| (new, old)).collect()
            }
        };
        let paths: Vec<_> = (paths.iter())
            .map(|p| {
                let old = named.get(*p).filter(|_| !there.contains_key(*p));
                (*p, old.map_or_else(|| (*p).to_owned(), String::clone), true)
            })
            .collect();
        let to = End::Tree(versions.from.to_owned());
        let missing = Lost::BaseMissing;
        *files = compare(tools, dir, &start, &to, &paths, missing, deadline)?;
    }
    Ok((spots.iter())
        .map(|spot| {
            let (path, file) = &all[&of(spot)][spot.path.as_str()];
            let find = |lines: &Lines| {
                let file = file.as_ref().map_err(|lost| *lost)?;
                let file = file.as_ref().ok_or(Lost::Changed)?;
                let (first, last) = file.find(lines).ok_or(Lost::Changed)?;
                Ok(Found {
                    blob: file.blob.clone(),
                    first,
                    last,
                })
            };
            let lines = match (&spot.lines, file) {
                (Some(lines), _) => find(lines).map(Some),
                // Whether its lines can be told is nothing to it.
                (None, Err(lost @ (Lost::FileGone | Lost::HeadMissing))) => Err(*lost),
                (None, _) => Ok(None),
            };
            Placed {
                path: path.clone(),
                lines,
            }
        })
        .collect())
}

/// Files by the path they were asked for by, each with its path here.
/// Its lines are read only if some were asked for.
type Files = HashMap<String, (String, Result<Option<File>, Lost>)>;

/// The files renamed from `from` to `to`, by their old paths.
fn renames(
    tools: &Tools,
    dir: &Path,
    from: &str,
    to: &End,
    deadline: Instant,
) -> Result<HashMap<String, String>, String> {
    let live = match to {
        End::Live => Some(Live::new(tools, dir, &[], deadline)?),
        End::Tree(_) => None,
    };
    let env = live.as_ref().map(|l| l.env());
    let mut args = DIFF.to_vec();
    args.extend(["--name-status", "--diff-filter=R", "-z", from]);
    if let End::Tree(to) = to {
        args.push(to);
    }
    args.push("--");
    let env = env.as_ref().map_or(&[][..], |e| &e[..]);
    let out = git(tools, dir, &args, env, deadline)?;
    // `R` score NUL old path NUL new path NUL
    let out = String::from_utf8_lossy(&out);
    let fields: Vec<&str> = out.split_terminator('\0').collect();
    Ok((fields.as_chunks::<3>().0.iter())
        .map(|[_, old, new]| ((*old).to_owned(), (*new).to_owned()))
        .collect())
}

/// A file in the pull request and here.
struct File {
    /// The id of `after`.
    blob: String,
    before: String,
    after: String,
    spans: Vec<Span>,
}

impl File {
    fn find(&self, lines: &Lines) -> Option<(u32, u32)> {
        let before: Vec<&str> = self.before.lines().collect();
        let after: Vec<&str> = self.after.lines().collect();
        let (first, last) = written_on(&before, lines)?;
        carry(&before, &after, &self.spans, first, last)
    }
}

/// Each of `asked`, a path, the one it has in `from` and whether its lines
/// are wanted, as the file there is in `from` and in `to`. `missing` is why
/// those are nowhere if its content in `from` isn't here.
fn compare(
    tools: &Tools,
    dir: &Path,
    from: &str,
    to: &End,
    asked: &[(&str, String, bool)],
    missing: Lost,
    deadline: Instant,
) -> Result<Files, String> {
    let ids_at = |tree: &str, paths: &BTreeSet<&str>| ids_in(tools, dir, tree, paths, deadline);
    let ids_after = |paths: &BTreeSet<&str>| match to {
        End::Tree(tree) => ids_at(tree, paths),
        End::Live => ids_now(tools, dir, paths, deadline),
    };
    let paths: BTreeSet<&str> = asked.iter().map(|(_, path, _)| path.as_str()).collect();
    let before = ids_at(from, &paths)?;
    let read = |blob: &str| -> Result<Option<String>, String> {
        let bytes = content(tools, dir, blob, deadline)?;
        Ok(bytes.map(|b| String::from_utf8_lossy(&b).into_owned()))
    };
    // A clone can lack the content of a commit it has, which then fails any
    // diff that takes it.
    let texts: HashMap<&str, Result<String, Lost>> = (asked.iter())
        .filter(|(.., lines)| *lines)
        .filter_map(|(_, path, _)| Some((path.as_str(), before.get(path)?)))
        .map(|(path, blob)| {
            let text = match read(blob) {
                Ok(Some(text)) => Ok(text),
                Ok(None) => Err(Lost::Changed),
                Err(_) => Err(missing),
            };
            (path, text)
        })
        .collect();
    for _ in 0..TRIES {
        let there = ids_after(&paths)?;
        let gone = |path: &str| before.contains_key(path) && !there.contains_key(path);
        let renamed = match paths.iter().any(|p| gone(p)) {
            true => renames(tools, dir, from, to, deadline)?,
            false => HashMap::new(),
        };
        let here: HashMap<&str, &str> = (paths.iter())
            .map(|path| {
                let new = renamed.get(*path).filter(|_| gone(path));
                (*path, new.map_or(*path, String::as_str))
            })
            .collect();
        let news: BTreeSet<&str> = here.values().copied().collect();
        let after = match news == paths {
            true => there,
            false => ids_after(&news)?,
        };
        let mut both: Vec<(&str, &str)> = (here.iter())
            .map(|(old, new)| (*old, *new))
            .filter(|(old, new)| {
                let there = matches!(texts.get(old), Some(Ok(_)));
                there && after.get(*new).is_some_and(|blob| *blob != before[*old])
            })
            .collect();
        // Nor may the content of `to` be here.
        let mut nows: HashMap<&str, Result<Option<String>, String>> = HashMap::new();
        if let End::Tree(_) = to {
            nows = (both.iter())
                .map(|(_, new)| (*new, read(&after[*new])))
                .collect();
            both.retain(|(_, new)| !matches!(nows.get(new), Some(Err(_))));
        }
        let spans = spans(tools, dir, from, to, &both, deadline)?;
        let mut files = Files::new();
        for (name, path, lines) in asked {
            let new = here[path.as_str()];
            let file = match (before.get(path), after.get(new)) {
                (Some(old), Some(blob)) => match texts.get(path.as_str()) {
                    None => Ok(None),
                    Some(Err(lost)) => Err(*lost),
                    Some(Ok(_)) if matches!(nows.get(new), Some(Err(_))) => Err(missing),
                    Some(Ok(before)) => {
                        let now = match to {
                            _ if old == blob => Some(before.clone()),
                            End::Tree(_) => nows.get(new).cloned().and_then(Result::ok).flatten(),
                            End::Live => (std::fs::read(dir.join(new)).ok())
                                .map(|b| String::from_utf8_lossy(&b).into_owned()),
                        };
                        // A file git named no changes of must be the same:
                        // one it couldn't name plainly isn't known to be.
                        now.map(|after| File {
                            blob: blob.clone(),
                            before: before.clone(),
                            after,
                            spans: spans.get(path).cloned().unwrap_or_default(),
                        })
                        .filter(File::adds_up)
                        .map(Some)
                        .ok_or(Lost::Changed)
                    }
                },
                // The pull request deletes it.
                (None, _) if !lines => Ok(None),
                _ => Err(Lost::FileGone),
            };
            files.insert((*name).to_owned(), (new.to_owned(), file));
        }
        // Lines are told of the content they were found in only if it was
        // the same all along.
        if *to != End::Live || ids_after(&news)? == after {
            return Ok(files);
        }
    }
    Err("the files kept changing while they were read".into())
}

impl File {
    /// `spans` turn `before` into `after`, but for whitespace.
    fn adds_up(&self) -> bool {
        let before: Vec<&str> = self.before.lines().collect();
        let after: Vec<&str> = self.after.lines().collect();
        let (mut old, mut new) = (0, 0);
        for span in &self.spans {
            let Some(len) = span.old.start.checked_sub(old) else {
                return false;
            };
            if span.new.start.checked_sub(new) != Some(len)
                || !same_run(before.get(old..old + len), after.get(new..new + len))
            {
                return false;
            }
            (old, new) = (span.old.end, span.new.end);
        }
        same_run(before.get(old..), after.get(new..))
    }
}

fn same_run(a: Option<&[&str]>, b: Option<&[&str]>) -> bool {
    a.zip(b)
        .is_some_and(|(a, b)| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)))
}

/// The ids of the files of `paths` that `tree` has.
fn ids_in(
    tools: &Tools,
    dir: &Path,
    tree: &str,
    paths: &BTreeSet<&str>,
    deadline: Instant,
) -> Result<HashMap<String, String>, String> {
    let mut args = vec![
        "--literal-pathspecs",
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        tree,
        "--",
    ];
    args.extend(paths);
    let out = git(tools, dir, &args, &[], deadline)?;
    // `mode SP type SP id TAB path NUL`
    Ok((String::from_utf8_lossy(&out).split('\0'))
        .filter_map(|entry| {
            let (what, path) = entry.split_once('\t')?;
            let mut what = what.split(' ');
            let (mode, kind, id) = (what.next()?, what.next()?, what.next()?);
            (kind == "blob" && mode != "120000").then(|| (path.to_owned(), id.to_owned()))
        })
        .collect())
}

/// The ids git gives the files of `paths` that are in the worktree now.
fn ids_now(
    tools: &Tools,
    dir: &Path,
    paths: &BTreeSet<&str>,
    deadline: Instant,
) -> Result<HashMap<String, String>, String> {
    let there: Vec<&str> = (paths.iter().copied())
        .filter(|path| {
            // Through a link, it would be another file.
            let file = dir.join(path);
            file.symlink_metadata().is_ok_and(|m| m.is_file())
                && (file
                    .parent()
                    .and_then(|p| chasm_core::os::canonicalize(p).ok()))
                .zip(chasm_core::os::canonicalize(dir).ok())
                .is_some_and(|(parent, dir)| parent.starts_with(dir))
        })
        .collect();
    if there.is_empty() {
        return Ok(HashMap::new());
    }
    let mut args = vec!["hash-object", "--"];
    args.extend(&there);
    let out = git(tools, dir, &args, &[], deadline)?;
    let out = String::from_utf8_lossy(&out);
    let ids: Vec<&str> = out.lines().collect();
    if ids.len() != there.len() {
        return Err("git hashed another number of files than it was given".into());
    }
    Ok((there.iter().zip(ids))
        .map(|(path, id)| ((*path).to_owned(), id.to_owned()))
        .collect())
}

/// Lines `old` of the file before that became lines `new`, both from 0; a
/// side with no lines is empty at where they would be.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Span {
    old: std::ops::Range<usize>,
    new: std::ops::Range<usize>,
}

/// What changed in each of `files`, but for whitespace: each its path in
/// `from`, which names it in the answer, and in `to`.
fn spans(
    tools: &Tools,
    dir: &Path,
    from: &str,
    to: &End,
    files: &[(&str, &str)],
    deadline: Instant,
) -> Result<HashMap<String, Vec<Span>>, String> {
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let paths: BTreeSet<&str> = files.iter().flat_map(|(old, new)| [*old, *new]).collect();
    let pathspecs = exact(&paths.into_iter().collect::<Vec<_>>());
    let pathspecs: Vec<&str> = pathspecs.iter().map(String::as_str).collect();
    let live = match to {
        End::Live => Some(Live::new(tools, dir, &pathspecs, deadline)?),
        End::Tree(_) => None,
    };
    let env = live.as_ref().map(|l| l.env());
    let mut args = DIFF.to_vec();
    // A user's config can set the context between hunks.
    args.extend(["-w", "--unified=0", "--inter-hunk-context=0", from]);
    if let End::Tree(to) = to {
        args.push(to);
    }
    args.push("--");
    args.extend(&pathspecs);
    let env = env.as_ref().map_or(&[][..], |e| &e[..]);
    let out = git_capped(tools, dir, &args, env, deadline, HUNKS_CAP)?
        .ok_or("the changes since the pull request are too large")?;
    let named: HashMap<String, &str> = (files.iter())
        .flat_map(|(old, new)| {
            let renamed = (old != new).then_some(*old);
            (sections(new, renamed).into_iter())
                // Of a file renamed, only the section that says so.
                .skip(usize::from(renamed.is_some()))
                .map(|line| (line, *old))
        })
        .collect();
    let mut spans: HashMap<String, Vec<Span>> = HashMap::new();
    let mut path = None;
    // A line of a file is led by a sign, so none looks like these.
    for line in String::from_utf8_lossy(&out).lines() {
        if line.starts_with("diff --git ") {
            path = named.get(line).copied();
        } else if let (Some(path), Some((ranges, _))) = (path, hunk_header(line)) {
            let (old_start, old_lines, new_start, new_lines) = ranges;
            let range = |start: u32, lines: u32| {
                // With no lines, it names the line before.
                let start = start as usize - usize::from(lines > 0);
                start..start + lines as usize
            };
            spans.entry(path.to_owned()).or_default().push(Span {
                old: range(old_start, old_lines),
                new: range(new_start, new_lines),
            });
        }
    }
    Ok(spans)
}

/// The lines of `file`, from 0, that `lines` are: its range if its text is
/// what the diff it was written on ends with, else its last line alone if
/// that has the text.
fn written_on(file: &[&str], lines: &Lines) -> Option<(usize, usize)> {
    let other = if lines.old { '+' } else { '-' };
    let hunk: Vec<&str> = (lines.hunk.lines())
        .filter(|l| !l.starts_with("@@") && !l.starts_with(other) && !l.starts_with('\\'))
        // An empty line can have lost the space that leads it.
        .map(|l| l.get(1..).unwrap_or(""))
        .collect();
    let last = (lines.line as usize).checked_sub(1)?;
    let reads = |first: usize| {
        let text = file.get(first..=last)?;
        let written = hunk.get(hunk.len().checked_sub(text.len())?..)?;
        let same = |(a, b): (&&str, &&str)| a.trim_end_matches('\r') == b.trim_end_matches('\r');
        text.iter().zip(written).all(same).then_some((first, last))
    };
    let start = lines
        .start
        .and_then(|start| (start as usize).checked_sub(1));
    (start.filter(|start| *start < last))
        .and_then(reads)
        .or_else(|| reads(last))
}

/// Where lines `first` to `last` of `before`, from 0, are in `after`, from
/// 1, if that is certain.
fn carry(
    before: &[&str],
    after: &[&str],
    spans: &[Span],
    first: usize,
    last: usize,
) -> Option<(u32, u32)> {
    let end = last + 1;
    let moved: isize = (spans.iter())
        .filter(|span| span.old.end <= first)
        .map(|span| span.new.len() as isize - span.old.len() as isize)
        .sum();
    let to = |line: usize| line.checked_add_signed(moved);
    for span in spans {
        let Span { old, new } = span;
        let inside = match old.is_empty() {
            true => first < old.start && old.start < end,
            false => old.start < end && first < old.end,
        };
        if inside {
            return None;
        }
        let above = old.end <= first;
        // Lines only added or only removed next to lines like them could as
        // well be those: then these may be the others. Each is looked for in
        // the version that has it.
        let run = match (old.is_empty(), new.is_empty()) {
            (true, false) => Some((after, new, to(first)?..to(end)?)),
            (false, true) => Some((before, old, first..end)),
            _ => None,
        };
        if let Some((text, run, these)) = run {
            let slid = slides(text, run, above);
            let reaches = match above {
                true => run.end + slid > these.start,
                false => run.start < these.end + slid,
            };
            if slid > 0 && reaches {
                return None;
            }
        }
    }
    let (now_first, now_last) = (to(first)?, to(last)?);
    let around = |lines: &[&str], line: Option<usize>| match line {
        // Before the first line and after the last are places too.
        None => Some(String::new()),
        Some(line) if line >= lines.len() => Some(String::new()),
        Some(line) => lines.get(line).map(|l| bare(l)),
    };
    let same_above = around(before, first.checked_sub(1))
        == around(after, now_first.checked_sub(1))
        && (first == 0) == (now_first == 0);
    let same_below = around(before, Some(end)) == around(after, Some(now_last + 1))
        && (end >= before.len()) == (now_last + 1 >= after.len());
    (same_above || same_below).then_some((now_first as u32 + 1, now_last as u32 + 1))
}

/// How many lines `run` of `lines` could be moved `down`, or up, and leave
/// the same text.
fn slides(lines: &[&str], run: &std::ops::Range<usize>, down: bool) -> usize {
    match down {
        true => (lines[run.start..].iter().zip(&lines[run.end..]))
            .take_while(|(a, b)| same(a, b))
            .count(),
        false => (lines[..run.end]
            .iter()
            .rev()
            .zip(lines[..run.start].iter().rev()))
        .take_while(|(a, b)| same(a, b))
        .count(),
    }
}

/// `line` without its whitespace, as `git diff -w` compares it.
fn bare(line: &str) -> String {
    line.chars().filter(|c| !c.is_whitespace()).collect()
}

fn same(a: &str, b: &str) -> bool {
    a == b || bare(a) == bare(b)
}

#[cfg(test)]
mod tests;
