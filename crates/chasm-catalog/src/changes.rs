//! A worktree's changes file by file, and one file's patch: what a review
//! of an agent's work reads.
//!
//! A comparison runs from a commit or tree to another tree, or to the
//! worktree's files now ([`End::Live`]), read through a private copy of
//! its index with its untracked files that aren't ignored added as
//! intent-to-add, as [`crate::DiffStat`]s are. Neither touches the
//! worktree's own index, so neither takes its lock.
//!
//! Both are bounded: a list stops at [`FILES_CAP`] files, and a patch is
//! [`Patch::TooLarge`] past [`PATCH_CAP`] bytes of git's output, keeps
//! [`PATCH_LINES`] lines and cuts each at [`LINE_CHARS`] characters.
//! Paths that aren't UTF-8 are read lossily, so such a file is listed but
//! its patch can't be asked for.

use std::path::Path;
use std::time::Instant;

use unicode_segmentation::UnicodeSegmentation;

use crate::diff::{Live, commit, git, git_capped, parse_numstat, trim_newline};
use crate::{Catalog, DiffStat, Target, Tools};

/// Files a list holds; the rest are counted.
pub const FILES_CAP: usize = 5000;
/// git's output for a list; past it the list fails.
const LIST_CAP: usize = 8 * 1024 * 1024;
/// git's output for one file's patch; past it the file is too large.
pub const PATCH_CAP: usize = 2 * 1024 * 1024;
/// Lines of a patch kept; the rest are cut off.
pub const PATCH_LINES: usize = 20_000;
/// Maximum Unicode scalars kept after the diff marker. A longer line
/// ends at a grapheme boundary followed by "…".
pub const LINE_CHARS: usize = 1000;

/// Bytes of a file its unchanged lines are read from at most.
const BLOB_CAP: usize = 64 * 1024 * 1024;
/// Lines of context around each change of a patch.
const CONTEXT: usize = 3;
/// More lines of context than a file has.
const ALL_CONTEXT: &str = "--unified=100000000";

/// Where a comparison ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// A commit or tree.
    Tree(String),
    /// The worktree's files now, untracked ones git doesn't ignore
    /// included.
    Live,
}

/// A file a comparison changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    /// Its path at the end, or for a deleted file at the start.
    pub path: String,
    /// Its path at the start, for a rename or copy.
    pub old_path: Option<String>,
    /// git's status letter: `A`, `C`, `D`, `M`, `R`, `T`. A file that
    /// became a directory, or the reverse, is `T`, its directory's files
    /// listed apart.
    pub status: char,
    /// Lines added and deleted; `None` for a binary file.
    pub lines: Option<(u64, u64)>,
    /// With [`Whitespace::Hidden`], its lines changed only in their
    /// whitespace: it is listed with no lines added or deleted. A file
    /// whose only change is its mode or path never is.
    pub whitespace_only: bool,
}

/// Whether a comparison counts changes to whitespace alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Whitespace {
    #[default]
    Shown,
    /// As `git diff -w`: a change to a line's whitespace alone is none.
    Hidden,
}

/// The files a comparison changes, in git's order (by path).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileList {
    pub files: Vec<ChangedFile>,
    /// Files past [`FILES_CAP`], not listed.
    pub omitted: usize,
}

/// One file's changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Patch {
    Hunks {
        hunks: Vec<Hunk>,
        /// Per hunk, the line git names as what it is in, such as a
        /// function's; empty for none.
        within: Vec<String>,
        /// Lines past [`PATCH_LINES`] were cut off.
        truncated: bool,
        /// The content of each side the file is on; none for either where
        /// its type changed.
        ids: Ids,
    },
    Binary,
    /// git's output passed [`PATCH_CAP`].
    TooLarge,
    /// The content is the same: only the mode or the path changed, or
    /// nothing did.
    Unchanged,
}

/// The full ids of a file's content before and after, as git hashes it. The
/// content before is always in the repository; what is after is only
/// there once it was added to git.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blobs {
    pub old: String,
    pub new: String,
}

/// The full id of a file's content on each side it is on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ids {
    pub old: Option<String>,
    pub new: Option<String>,
}

impl Ids {
    /// The two versions compared; `None` unless the file is there on both
    /// sides and is the same kind of file.
    pub fn both(&self) -> Option<Blobs> {
        Some(Blobs {
            old: self.old.clone()?,
            new: self.new.clone()?,
        })
    }
}

/// Part of a patch: where it starts in the old and the new file, from 1
/// (the line before for a side with no lines), and its lines, each led by
/// ` `, `-` or `+`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<String>,
}

/// The commit the worktree at `dir` is compared from: with `uncommitted`
/// its HEAD, otherwise the base [`crate::DiffStat`]s count from without an
/// explicit target. An unborn branch starts from the empty tree.
pub fn base(
    tools: &Tools,
    dir: &Path,
    uncommitted: bool,
    deadline: Instant,
) -> Result<String, String> {
    let catalog = Catalog::load_by(tools, dir, Some(deadline)).map_err(|e| e.to_string())?;
    let dir = chasm_core::os::canonicalize(dir).map_err(|e| e.to_string())?;
    let at = (catalog.worktrees.iter())
        .position(|w| w.path == dir)
        .ok_or_else(|| format!("{} is not a worktree of its repository", dir.display()))?;
    base_in(tools, &catalog, at, uncommitted, None, deadline)
}

/// [`base`] of the worktree at `at` of `catalog`, as loaded.
pub fn base_in(
    tools: &Tools,
    catalog: &Catalog,
    at: usize,
    uncommitted: bool,
    target: Option<&Target>,
    deadline: Instant,
) -> Result<String, String> {
    let worktree = &catalog.worktrees[at];
    let Some(head) = commit(worktree) else {
        return empty_tree(tools, &worktree.path, deadline);
    };
    if uncommitted {
        return Ok(head.to_owned());
    }
    catalog.diff_base(tools, at, target, deadline)
}

/// The id of the tree with nothing in it, in the repository's hash.
pub fn empty_tree(tools: &Tools, dir: &Path, deadline: Instant) -> Result<String, String> {
    let out = git(
        tools,
        dir,
        &["hash-object", "-t", "tree", "/dev/null"],
        &[],
        deadline,
    )?;
    Ok(String::from_utf8_lossy(trim_newline(&out)).into_owned())
}

/// The arguments every comparison's `git diff` takes, before its ends.
pub(crate) const DIFF: &[&str] = &[
    "-c",
    "core.splitIndex=false",
    "-c",
    "core.quotePath=false",
    "-c",
    "diff.suppressBlankEmpty=false",
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-relative",
    "--full-index",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--find-renames",
    "--ignore-submodules=dirty",
    "--submodule=short",
];

/// The files changed from `from` to `to` in the worktree at `dir`. With
/// whitespace hidden, a file is still listed when its only changes were to
/// whitespace, so the list holds the same files either way; its counts are
/// `-w`'s.
pub fn files(
    tools: &Tools,
    dir: &Path,
    from: &str,
    to: &End,
    whitespace: Whitespace,
    deadline: Instant,
) -> Result<FileList, String> {
    let live = match to {
        End::Live => Some(Live::new(tools, dir, &[], deadline)?),
        End::Tree(_) => None,
    };
    let env = live.as_ref().map(|l| l.env());
    let env = env.as_ref().map_or(&[][..], |e| &e[..]);
    let list = |extra: &[&str]| {
        let mut args: Vec<&str> = DIFF.to_vec();
        args.extend(extra);
        args.extend(["--raw", "--numstat", "-z", from]);
        if let End::Tree(to) = to {
            args.push(to);
        }
        args.push("--");
        let out = git_capped(tools, dir, &args, env, deadline, LIST_CAP)?
            .ok_or("too many files changed to list")?;
        parse_files(&out)
    };
    let mut files = list(&[])?;
    if whitespace == Whitespace::Hidden {
        let counted = list(&["-w"])?;
        hide_whitespace(&mut files.files, &counted.files);
    }
    Ok(files)
}

/// What changed in the worktree at `dir` from each of `froms`, commits or
/// trees, to its files now, counted as [`files`] lists it. `None` for a
/// worktree whose files were never checked out.
pub fn totals(
    tools: &Tools,
    dir: &Path,
    froms: &[&str],
    deadline: Instant,
) -> Result<Option<Vec<DiffStat>>, String> {
    let live = Live::new(tools, dir, &[], deadline)?;
    // Unborn, HEAD has no files to miss.
    if live.unpopulated
        && git(tools, dir, &["ls-tree", "HEAD"], &[], deadline).is_ok_and(|t| !t.is_empty())
    {
        return Ok(None);
    }
    let env = live.env();
    let total = &|from: &str| {
        let mut args = DIFF.to_vec();
        args.extend(["--numstat", "-z", from, "--"]);
        parse_numstat(&git(tools, dir, &args, &env, deadline)?)
    };
    let mut distinct = froms.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    let read = std::thread::scope(|scope| {
        let reads: Vec<_> = (distinct.iter())
            .map(|&from| scope.spawn(move || total(from)))
            .collect();
        (reads.into_iter())
            .map(|read| read.join().expect("counting changes"))
            .collect::<Result<Vec<DiffStat>, String>>()
    })?;
    let of = |from: &&str| Some(read[distinct.binary_search(from).ok()?]);
    Ok(Some(froms.iter().filter_map(of).collect()))
}

/// Gives `files` the counts of `counted`, the same comparison's files
/// with whitespace hidden. `-w` leaves out a file whose lines changed only
/// in whitespace: it keeps no lines and is marked so.
fn hide_whitespace(files: &mut [ChangedFile], counted: &[ChangedFile]) {
    let key = |f: &ChangedFile| (f.path.clone(), f.old_path.clone());
    let counts: std::collections::HashMap<_, _> =
        counted.iter().map(|f| (key(f), f.lines)).collect();
    for file in files {
        match counts.get(&key(file)) {
            Some(lines) => file.lines = *lines,
            None if file.lines.is_some_and(|(a, d)| a + d > 0) => {
                file.lines = Some((0, 0));
                file.whitespace_only = true;
            }
            None => {}
        }
    }
}

/// The patch of the file at `path`, at `old_path` before a rename or
/// copy, from `from` to `to` in the worktree at `dir`.
#[allow(clippy::too_many_arguments)]
pub fn patch(
    tools: &Tools,
    dir: &Path,
    from: &str,
    to: &End,
    path: &str,
    old_path: Option<&str>,
    whitespace: Whitespace,
    deadline: Instant,
) -> Result<Patch, String> {
    let out = file_diff(
        tools,
        dir,
        (from, to),
        (path, old_path),
        whitespace,
        "--unified=3",
        PATCH_CAP,
        deadline,
    )?;
    Ok(match out {
        None => Patch::TooLarge,
        Some(out) => parse_patch(&out, &sections(path, old_path)),
    })
}

/// git's diff of one file with `context`, or `None` past `cap` bytes.
#[allow(clippy::too_many_arguments)]
fn file_diff(
    tools: &Tools,
    dir: &Path,
    (from, to): (&str, &End),
    (path, old_path): (&str, Option<&str>),
    whitespace: Whitespace,
    context: &str,
    cap: usize,
    deadline: Instant,
) -> Result<Option<Vec<u8>>, String> {
    let paths: Vec<&str> = old_path.into_iter().chain([path]).collect();
    let pathspecs = exact(&paths);
    let pathspecs: Vec<&str> = pathspecs.iter().map(String::as_str).collect();
    let live = match to {
        End::Live => Some(Live::new(tools, dir, &pathspecs, deadline)?),
        End::Tree(_) => None,
    };
    let mut args = DIFF.to_vec();
    if whitespace == Whitespace::Hidden {
        args.push("-w");
    }
    args.extend([context, from]);
    if let End::Tree(to) = to {
        args.push(to);
    }
    args.push("--");
    args.extend(&pathspecs);
    let env = live.as_ref().map(|l| l.env());
    git_capped(
        tools,
        dir,
        &args,
        env.as_ref().map_or(&[][..], |e| &e[..]),
        deadline,
        cap,
    )
}

/// The content of `blob`, or `None` past [`BLOB_CAP`].
pub(crate) fn content(
    tools: &Tools,
    dir: &Path,
    blob: &str,
    deadline: Instant,
) -> Result<Option<Vec<u8>>, String> {
    git_capped(
        tools,
        dir,
        &["cat-file", "blob", blob],
        &[],
        deadline,
        BLOB_CAP,
    )
}

/// How many unchanged lines the file has after the last hunk of `patch`:
/// none if they can't be told, as when the patch was cut off.
pub fn lines_after(tools: &Tools, dir: &Path, patch: &Patch, deadline: Instant) -> u32 {
    let Patch::Hunks {
        hunks,
        truncated: false,
        ids,
        ..
    } = patch
    else {
        return 0;
    };
    let Some(blobs) = ids.both() else { return 0 };
    let Some(last) = hunks.last() else { return 0 };
    let context = (last.lines.iter().rev())
        .take_while(|line| line.starts_with(' '))
        .count();
    // Less context than asked for is all there is.
    if context < CONTEXT {
        return 0;
    }
    let Ok(Some(old)) = content(tools, dir, &blobs.old, deadline) else {
        return 0;
    };
    let olds = (last.lines.iter())
        .filter(|line| !line.starts_with('+'))
        .count();
    let lines = String::from_utf8_lossy(&old).lines().count();
    lines.saturating_sub((last.old_start as usize + olds).saturating_sub(1)) as u32
}

/// `count` lines from line `start` on of the content before a comparison,
/// `blob`: with whitespace shown, those a patch leaves out as unchanged
/// are the same on both sides. At most [`PATCH_LINES`] and [`PATCH_CAP`]
/// bytes of them, cut as a patch's are.
pub fn old_lines(
    tools: &Tools,
    dir: &Path,
    blob: &str,
    start: u32,
    count: u32,
    deadline: Instant,
) -> Result<Vec<String>, String> {
    let bytes = content(tools, dir, blob, deadline)?.ok_or("the file is too large")?;
    let text = String::from_utf8_lossy(&bytes);
    let lines = text.lines().skip(start.saturating_sub(1) as usize);
    Ok(bounded(lines.take(count as usize)))
}

/// The unchanged lines of the file at `path` that are lines `start` on of
/// its content before, `count` of them, as they are after: with
/// whitespace hidden, that of the two sides may differ. Bounded as
/// [`old_lines`] is. `None` if the file is no longer the `blobs` compared.
#[allow(clippy::too_many_arguments)]
pub fn kept_lines(
    tools: &Tools,
    dir: &Path,
    ends: (&str, &End),
    (path, old_path): (&str, Option<&str>),
    blobs: &Blobs,
    start: u32,
    count: u32,
    deadline: Instant,
) -> Result<Option<Vec<String>>, String> {
    let out = file_diff(
        tools,
        dir,
        ends,
        (path, old_path),
        Whitespace::Hidden,
        ALL_CONTEXT,
        BLOB_CAP,
        deadline,
    )?
    .ok_or("the file is too large")?;
    let text = String::from_utf8_lossy(&out);
    let sections = sections(path, old_path);
    let mut wanted = false;
    let mut same = false;
    // The line of the content before that comes next, in the hunk.
    let mut old = None;
    let mut found = Vec::new();
    for line in text.lines() {
        let Some(at) = old else {
            if line.starts_with("diff --git ") {
                wanted = line.starts_with("diff --git \"") || sections.iter().any(|s| s == line);
            } else if wanted && let Some(index) = index_line(line) {
                same = index == *blobs;
            } else if wanted && let Some(((start, ..), _)) = hunk_header(line) {
                // All of the file is in one hunk.
                old = Some(start);
            }
            continue;
        };
        if line.starts_with("diff --git ") {
            break;
        }
        match line.as_bytes().first() {
            None | Some(b' ') => {
                if at >= start && at - start < count {
                    found.push(line.get(1..).unwrap_or(""));
                }
                old = Some(at + 1);
            }
            Some(b'-') => old = Some(at + 1),
            _ => {}
        }
    }
    Ok(same.then(|| bounded(found.into_iter())))
}

/// `lines` as a patch keeps them, up to its bounds.
fn bounded<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut bytes = 0;
    (lines.take(PATCH_LINES))
        .map(|line| cut(line).unwrap_or_else(|| line.to_owned()))
        .take_while(|line| {
            bytes += line.len() + 1;
            bytes <= PATCH_CAP
        })
        .collect()
}

/// The contents compared, as a patch's `index` line names them.
fn index_line(line: &str) -> Option<Blobs> {
    let ids = line.strip_prefix("index ")?.split(' ').next()?;
    let (old, new) = ids.split_once("..")?;
    Some(Blobs {
        old: old.to_owned(),
        new: new.to_owned(),
    })
}

/// git's output for a scope's whole diff; past it the scope is read file
/// by file.
pub const SCOPE_CAP: usize = 16 * 1024 * 1024;

/// The diff of every file of a comparison, read once, so each file's
/// [`Patch`] is cut out of it rather than asked of git again.
pub struct ScopeDiff {
    bytes: Vec<u8>,
    /// Where each file's sections are, by their `diff --git` line.
    sections: std::collections::HashMap<String, Vec<std::ops::Range<usize>>>,
}

/// The whole diff from `from` to `to` in the worktree at `dir`, or `None`
/// when git's output passes [`SCOPE_CAP`].
pub fn scope_diff(
    tools: &Tools,
    dir: &Path,
    from: &str,
    to: &End,
    whitespace: Whitespace,
    deadline: Instant,
) -> Result<Option<ScopeDiff>, String> {
    let live = match to {
        End::Live => Some(Live::new(tools, dir, &[], deadline)?),
        End::Tree(_) => None,
    };
    let mut args = DIFF.to_vec();
    if whitespace == Whitespace::Hidden {
        args.push("-w");
    }
    args.extend(["--unified=3", from]);
    if let End::Tree(to) = to {
        args.push(to);
    }
    args.push("--");
    let env = live.as_ref().map(|l| l.env());
    let out = git_capped(
        tools,
        dir,
        &args,
        env.as_ref().map_or(&[][..], |e| &e[..]),
        deadline,
        SCOPE_CAP,
    )?;
    Ok(out.map(ScopeDiff::new))
}

impl ScopeDiff {
    fn new(bytes: Vec<u8>) -> Self {
        const HEADER: &[u8] = b"diff --git ";
        let mut starts = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at..].starts_with(HEADER) {
                starts.push(at);
            }
            // A hunk's lines begin with ` `, `+` or `-`, so a header
            // can't be one of them.
            at = match bytes[at..].iter().position(|&b| b == b'\n') {
                Some(n) => at + n + 1,
                None => bytes.len(),
            };
        }
        let mut sections: std::collections::HashMap<String, Vec<std::ops::Range<usize>>> =
            std::collections::HashMap::new();
        for (i, &start) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(bytes.len());
            let line_end = bytes[start..end]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(end, |n| start + n);
            let header = String::from_utf8_lossy(&bytes[start..line_end]).into_owned();
            sections.entry(header).or_default().push(start..end);
        }
        Self { bytes, sections }
    }

    /// Bytes held.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// What [`patch`] reads of the file at `path`, at `old_path` before a
    /// rename or copy. `None` for a path git quotes in its headers, which
    /// can't be told from the other quoted ones here: it is read alone.
    pub fn patch(&self, path: &str, old_path: Option<&str>) -> Option<Patch> {
        let quoted = |p: &str| {
            p.bytes()
                .any(|b| b < 0x20 || b == 0x7f || b == b'"' || b == b'\\')
        };
        if quoted(path) || old_path.is_some_and(quoted) {
            return None;
        }
        let wanted = sections(path, old_path);
        let mut ranges: Vec<&std::ops::Range<usize>> = (wanted.iter())
            .filter_map(|header| self.sections.get(header))
            .flatten()
            .collect();
        ranges.sort_by_key(|r| r.start);
        let mut text = Vec::new();
        for range in ranges {
            text.extend_from_slice(&self.bytes[range.clone()]);
        }
        if text.len() > PATCH_CAP {
            return Some(Patch::TooLarge);
        }
        Some(parse_patch(&text, &wanted))
    }
}

/// Pathspecs matching the files at `paths` and nothing under them: a
/// pathspec naming a file that is a directory on the other side would
/// match the directory's files too. A path with another of `paths` under
/// it keeps its directory, as excluding it would exclude that one; the
/// sections [`parse_patch`] keeps leave the directory's other files out.
pub(crate) fn exact(paths: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for path in paths {
        out.push(format!(":(top,literal){path}"));
        let under = format!("{path}/");
        if !paths.iter().any(|p| p.starts_with(&under)) {
            out.push(format!(":(top,literal,exclude){under}"));
        }
    }
    out
}

/// Reads `git diff --raw --numstat -z`: every raw record
/// (`:modes oids status\0path\0`, or `\0old\0new\0` for a rename or
/// copy), then a numstat record for each in the same order
/// (`added\tdeleted\tpath\0`, or `added\tdeleted\t\0old\0new\0`; `-`
/// counts for a binary file).
fn parse_files(bytes: &[u8]) -> Result<FileList, String> {
    let mut list = FileList::default();
    if bytes.is_empty() {
        return Ok(list);
    }
    let body = bytes
        .strip_suffix(b"\0")
        .ok_or("diff output is not NUL-terminated")?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut fields = body.split(|&b| b == 0).peekable();
    let mut raw = Vec::new();
    while let Some(record) = fields.next_if(|f| f.starts_with(b":")) {
        let status = (record.rsplit(|&b| b == b' ').next())
            .and_then(|s| s.first())
            .map(|&b| b as char)
            .ok_or_else(|| format!("malformed raw record {:?}", text(record)))?;
        let first = fields.next().ok_or("diff output ends inside a record")?;
        let (path, old_path) = if matches!(status, 'R' | 'C') {
            let new = fields.next().ok_or("diff output ends inside a rename")?;
            (text(new), Some(text(first)))
        } else {
            (text(first), None)
        };
        raw.push((status, path, old_path));
    }
    for (i, (status, path, old_path)) in raw.into_iter().enumerate() {
        let record = fields.next().ok_or("diff output lacks a numstat record")?;
        let mut columns = record.splitn(3, |&b| b == b'\t');
        let (Some(added), Some(deleted), Some(named)) =
            (columns.next(), columns.next(), columns.next())
        else {
            return Err(format!("malformed numstat record {:?}", text(record)));
        };
        if named.is_empty() && (fields.next().is_none() || fields.next().is_none()) {
            return Err("diff output ends inside a rename".into());
        }
        let count = |field: &[u8]| std::str::from_utf8(field).ok()?.parse::<u64>().ok();
        let lines = match (added, deleted) {
            (b"-", b"-") => None,
            _ => Some(
                count(added)
                    .zip(count(deleted))
                    .ok_or_else(|| format!("bad numstat counts {:?}", text(record)))?,
            ),
        };
        if i >= FILES_CAP {
            list.omitted += 1;
            continue;
        }
        list.files.push(ChangedFile {
            path,
            old_path,
            status,
            lines,
            whitespace_only: false,
        });
    }
    if fields.next().is_some() {
        return Err("diff output has more numstat records than files".into());
    }
    swapped(&mut list.files);
    Ok(list)
}

/// Marks `T` a file added or deleted where a directory of the same name
/// was deleted or added, as git lists the file and the directory's files
/// apart.
fn swapped(files: &mut [ChangedFile]) {
    let mut paths: Vec<&str> = (files.iter())
        .flat_map(|f| [Some(f.path.as_str()), f.old_path.as_deref()])
        .flatten()
        .collect();
    paths.sort_unstable();
    let swaps: Vec<bool> = (files.iter())
        .map(|f| {
            let under = format!("{}/", f.path);
            let at = paths.partition_point(|p| *p < under.as_str());
            matches!(f.status, 'A' | 'D') && paths.get(at).is_some_and(|p| p.starts_with(&under))
        })
        .collect();
    for (file, swap) in files.iter_mut().zip(swaps) {
        if swap {
            file.status = 'T';
        }
    }
}

/// The `diff --git` lines of the sections of the file at `path`, at
/// `old_path` before a rename or copy: the rename's, or the file's on its
/// own, and a type change's second section.
pub(crate) fn sections(path: &str, old_path: Option<&str>) -> Vec<String> {
    let mut out = vec![format!("diff --git a/{path} b/{path}")];
    if let Some(old) = old_path {
        out.push(format!("diff --git a/{old} b/{path}"));
    }
    out
}

/// Reads one file's `git diff`: each section's headers, then hunks led by
/// `@@ -old[,n] +new[,n] @@` and holding as many lines as those counts
/// say. Only sections whose `diff --git` line is one of `sections` count,
/// as the pathspecs of a file renamed into or out of a directory of its
/// name match the directory's other files too; a header git quoted counts.
/// A file whose type changed has two sections; their hunks follow each
/// other.
fn parse_patch(bytes: &[u8], sections: &[String]) -> Patch {
    let text = String::from_utf8_lossy(bytes);
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut within = Vec::new();
    let mut kept = 0;
    // The old and the new lines the open hunk has still to hold.
    let mut left = (0u32, 0u32);
    let mut wanted = true;
    let mut index: Vec<Blobs> = Vec::new();
    // A file of another type has a section for each, and one that is only
    // on one side has no content on the other.
    let read = |hunks, within, truncated, index: Vec<Blobs>| {
        let there = |id: String| id.bytes().any(|b| b != b'0').then_some(id);
        let ids = <[Blobs; 1]>::try_from(index).map_or_else(
            |_| Ids::default(),
            |[Blobs { old, new }]| Ids {
                old: there(old),
                new: there(new),
            },
        );
        Patch::Hunks {
            hunks,
            within,
            truncated,
            ids,
        }
    };
    for line in text.lines() {
        if left == (0, 0) {
            if line.starts_with("diff --git ") {
                wanted = line.starts_with("diff --git \"") || sections.iter().any(|s| s == line);
                continue;
            }
            if !wanted {
                continue;
            }
            if let Some(ids) = index_line(line) {
                index.push(ids);
            } else if let Some((ranges, place)) = hunk_header(line) {
                let (old_start, old_lines, new_start, new_lines) = ranges;
                if kept >= PATCH_LINES {
                    return read(hunks, within, true, index);
                }
                hunks.push(Hunk {
                    old_start,
                    new_start,
                    lines: Vec::new(),
                });
                within.push(place.to_owned());
                left = (old_lines, new_lines);
            } else if hunks.is_empty()
                && (line.starts_with("Binary files ") || line == "GIT binary patch")
            {
                return Patch::Binary;
            }
            continue;
        }
        // An empty line is an empty context line, as git writes it with
        // `diff.suppressBlankEmpty`.
        let (old, new) = match line.as_bytes().first() {
            None | Some(b' ') => (1, 1),
            Some(b'-') => (1, 0),
            Some(b'+') => (0, 1),
            // `\ No newline at end of file` is no line.
            _ => continue,
        };
        left = (left.0.saturating_sub(old), left.1.saturating_sub(new));
        if kept >= PATCH_LINES {
            return read(hunks, within, true, index);
        }
        kept += 1;
        let line = if line.is_empty() { " " } else { line };
        let hunk = hunks.last_mut().expect("a hunk was started");
        hunk.lines.push(patch_line(line));
    }
    if hunks.is_empty() {
        return Patch::Unchanged;
    }
    read(hunks, within, false, index)
}

fn patch_line(line: &str) -> String {
    let (marker, text) = line.split_at(1);
    match cut(text) {
        Some(text) => format!("{marker}{text}"),
        None => line.to_owned(),
    }
}

/// `text` cut at [`LINE_CHARS`], if it is longer.
fn cut(text: &str) -> Option<String> {
    let (at, next) = text.char_indices().nth(LINE_CHARS)?;
    // Include the first omitted scalar and walk back to its grapheme's
    // start. The rest of that grapheme could span the entire file.
    let sample = &text[..at + next.len_utf8()];
    let (end, _) = sample.grapheme_indices(true).next_back().unwrap();
    Some(format!("{}…", &text[..end]))
}

/// Where a hunk starts and how many lines it has in the old file, then in
/// the new.
type Ranges = (u32, u32, u32, u32);

/// The old start and count and the new start and count of
/// `@@ -a[,b] +c[,d] @@`, where a count left out is 1, and the line after
/// it.
pub(crate) fn hunk_header(line: &str) -> Option<(Ranges, &str)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, place) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |range: &str| -> Option<(u32, u32)> {
        match range.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((range.parse().ok()?, 1)),
        }
    };
    let (old_start, old_lines) = range(old)?;
    let (new_start, new_lines) = range(new)?;
    Some(((old_start, old_lines, new_start, new_lines), place.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(status: char, path: &str, old: Option<&str>, lines: Option<(u64, u64)>) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            old_path: old.map(Into::into),
            status,
            lines,
            whitespace_only: false,
        }
    }

    #[test]
    fn pairs_raw_records_with_their_counts() {
        let out = b":100644 100644 aaaaaaa bbbbbbb M\0b.bin\0\
:100644 100755 ccccccc ccccccc M\0m.sh\0\
:000000 100644 0000000 ddddddd A\0u.txt\0\
:100644 100644 eeeeeee fffffff R085\0x.txt\0y.txt\0\
-\t-\tb.bin\x000\t0\tm.sh\x001\t0\tu.txt\x001\t0\t\0x.txt\0y.txt\0";
        let list = parse_files(out).unwrap();
        assert_eq!(
            list.files,
            [
                file('M', "b.bin", None, None),
                file('M', "m.sh", None, Some((0, 0))),
                file('A', "u.txt", None, Some((1, 0))),
                file('R', "y.txt", Some("x.txt"), Some((1, 0))),
            ]
        );
        assert_eq!(list.omitted, 0);
    }

    #[test]
    fn rejects_mismatched_or_cut_output() {
        for out in [
            &b":100644 100644 a b M\0p\0"[..],
            b":100644 100644 a b M\0p\x001\t1\tp",
            b":100644 100644 a b R100\0old\0",
            b"1\t1\tp\0",
        ] {
            assert!(parse_files(out).is_err(), "{out:?}");
        }
        assert_eq!(parse_files(b""), Ok(FileList::default()));
    }

    #[test]
    fn reads_hunks_and_skips_headers_and_no_newline_markers() {
        let out = b"diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n\
@@ -1,2 +1,2 @@ fn main\n-old\n+new\n same\n\\ No newline at end of file\n\
@@ -10 +10,0 @@\n-gone\n";
        assert_eq!(
            parse_patch(out, &sections("f", None)),
            Patch::Hunks {
                hunks: vec![
                    Hunk {
                        old_start: 1,
                        new_start: 1,
                        lines: vec!["-old".into(), "+new".into(), " same".into()],
                    },
                    Hunk {
                        old_start: 10,
                        new_start: 10,
                        lines: vec!["-gone".into()],
                    },
                ],
                within: vec!["fn main".into(), String::new()],
                truncated: false,
                ids: Ids {
                    old: Some("1".into()),
                    new: Some("2".into()),
                },
            }
        );
    }

    #[test]
    fn an_empty_line_in_a_hunk_is_an_empty_context_line() {
        // As git writes it with `diff.suppressBlankEmpty`.
        let out = b"@@ -1,3 +1,3 @@\n a\n\n-b\n+c\n";
        let Patch::Hunks { hunks, .. } = parse_patch(out, &[]) else {
            panic!("hunks expected");
        };
        assert_eq!(hunks[0].lines, [" a", " ", "-b", "+c"]);
    }

    #[test]
    fn a_second_sections_headers_are_no_lines() {
        // A symlink that became a file: its removal, then its addition.
        let out = b"diff --git a/l b/l\ndeleted file mode 120000\n--- a/l\n+++ /dev/null\n\
@@ -1 +0,0 @@\n-target\n\\ No newline at end of file\n\
diff --git a/l b/l\nnew file mode 100644\n--- /dev/null\n+++ b/l\n\
@@ -0,0 +1 @@\n+text\n";
        let Patch::Hunks { hunks, .. } = parse_patch(out, &sections("l", None)) else {
            panic!("hunks expected");
        };
        let lines: Vec<&str> = hunks
            .iter()
            .flat_map(|h| &h.lines)
            .map(String::as_str)
            .collect();
        assert_eq!(lines, ["-target", "+text"]);
    }

    /// Of a file renamed into a directory of its name, its own section
    /// counts, not those of the directory's other files.
    #[test]
    fn only_the_file_s_own_sections_count() {
        let out = b"diff --git a/config b/config/main\nsimilarity index 90%\n\
rename from config\nrename to config/main\n--- a/config\n+++ b/config/main\n\
@@ -1 +1 @@\n-a\n+b\n\
diff --git a/config/extra b/config/extra\nnew file mode 100644\n--- /dev/null\n\
+++ b/config/extra\n@@ -0,0 +1 @@\n+other\n\
diff --git a/config/bin b/config/bin\nBinary files /dev/null and b/config/bin differ\n";
        let Patch::Hunks { hunks, .. } = parse_patch(out, &sections("config/main", Some("config")))
        else {
            panic!("hunks expected");
        };
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines, ["-a", "+b"]);
    }

    #[test]
    fn a_patch_without_hunks_is_binary_or_unchanged() {
        let binary = b"diff --git a/b b/b\nindex 1..2 100644\nBinary files a/b and b/b differ\n";
        assert_eq!(parse_patch(binary, &sections("b", None)), Patch::Binary);
        let mode = b"diff --git a/m b/m\nold mode 100644\nnew mode 100755\n";
        assert_eq!(parse_patch(mode, &sections("m", None)), Patch::Unchanged);
        assert_eq!(parse_patch(b"", &[]), Patch::Unchanged);
    }

    #[test]
    fn patch_lines_keep_whole_graphemes_within_the_limit() {
        for (room, tail, expected) in [
            (1, "a", "a"),
            (1, "ab", "a…"),
            (1, "éa", "é…"),
            (2, "e\u{301}", "e\u{301}"),
            (2, "e\u{301}a", "e\u{301}…"),
            (1, "e\u{301}", "…"),
            (1, "👩‍💻", "…"),
            (2, "👩‍💻", "…"),
            (3, "👩‍💻a", "👩‍💻…"),
            (1, "👍🏽", "…"),
            (3, "🇫🇮🇸🇪", "🇫🇮…"),
        ] {
            let prefix = "x".repeat(LINE_CHARS - room);
            let out = format!("@@ -1 +1 @@\n {prefix}{tail}\n");
            let Patch::Hunks {
                hunks, truncated, ..
            } = parse_patch(out.as_bytes(), &[])
            else {
                panic!("hunks expected");
            };
            assert!(!truncated);
            assert_eq!(hunks[0].lines, [format!(" {prefix}{expected}")], "{tail:?}");
        }
    }

    #[test]
    fn a_grapheme_longer_than_the_limit_leaves_the_marker_intact() {
        let marks = "\u{301}".repeat(500_000);
        let prefix = "x".repeat(LINE_CHARS - 1);
        let out = format!("@@ -1 +1 @@\n-{marks}\n+{prefix}e{marks}\n");
        let Patch::Hunks { hunks, .. } = parse_patch(out.as_bytes(), &[]) else {
            panic!("hunks expected");
        };
        assert_eq!(hunks[0].lines, ["-…".to_owned(), format!("+{prefix}…")]);
    }

    #[test]
    fn long_patches_and_lines_are_cut() {
        let mut out = String::from("@@ -1,0 +1,30000 @@\n");
        for _ in 0..PATCH_LINES + 5 {
            out.push_str("+x\n");
        }
        let Patch::Hunks {
            hunks, truncated, ..
        } = parse_patch(out.as_bytes(), &[])
        else {
            panic!("hunks expected");
        };
        assert!(truncated);
        assert_eq!(hunks[0].lines.len(), PATCH_LINES);

        let long = format!("@@ -1 +1 @@\n+{}\n", "é".repeat(LINE_CHARS * 2));
        let Patch::Hunks { hunks, .. } = parse_patch(long.as_bytes(), &[]) else {
            panic!("hunks expected");
        };
        let line = &hunks[0].lines[0];
        assert_eq!(line.chars().count(), LINE_CHARS + 2);
        assert!(line.ends_with('…'));
    }
}
