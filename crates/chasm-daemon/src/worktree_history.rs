//! `WorktreeHistory`: a worktree's commits against its base, with the turn
//! each was made in ([`chasm_worktree::history`]).
//!
//! # A commit's turn
//!
//! A turn runs from its prompt until the agent's last work before the next
//! one, as the session's timeline has it: what the user commits between
//! two turns belongs to neither. A commit made once, its author and
//! committer dates the same, is of the turn running then, unless the HEADs
//! the checkpoints around the turn recorded say otherwise: HEAD had it
//! before the turn, or lacked it after. A rewritten commit has a hash no
//! checkpoint knows, so it goes by its author date alone, which a rebase
//! and an amend keep. A commit two turns could have made, of two sessions
//! at work in the worktree at once, is of neither.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chasm_catalog::changes::{self, End};
use chasm_catalog::{Catalog, Target, Tools, upstream};
use chasm_model::reducer::ItemSeq;
use chasm_model::{ActionId, Harness, SessionId, TurnState};
use chasm_protocol::{
    ChangeScope, ConflictedFile, DiffStat, FetchError, HistoryBase, HistoryCommit, HistoryRemote,
    HistoryTurn, LastTurn, MAX_BASE_COMMITS, MAX_CONFLICTS, MAX_EARLIER_COMMITS,
    MAX_HISTORY_COMMITS, MAX_NAMED_COMMITS, StoppedRebase, WorktreeHistory, WorktreeRef,
};
use chasm_worktree::GitError;
use chasm_worktree::history::{self, Commit, Graph};
use rusqlite::{OptionalExtension, params};

use crate::refs_memo::{self, SidesKey};
use crate::{Shared, now_ms};

/// How long predicting conflicts may take of a history's time.
const PREDICT: Duration = Duration::from_secs(8);
/// Predictions kept.
const PREDICTIONS: usize = 64;
/// Bytes of messages below the subject that [`named`] gives at most.
const NAMED_BODY_BYTES: usize = 1 << 20;
/// Ended turns whose end is kept.
const ENDS: usize = 4096;

/// The base's and HEAD's commits, and the one after which HEAD's own start
/// where a rebase has to name it.
type Pair = (PathBuf, String, String, Option<String>);

/// What histories keep between reads: nothing in it changes.
#[derive(Default)]
pub(crate) struct Cache {
    /// The files two commits conflict in, least recently asked first.
    conflicts: Mutex<Vec<(Pair, Option<Vec<String>>)>>,
    /// When the agent last worked in a turn another began after, by
    /// session and prompt.
    ends: Mutex<HashMap<TurnKey, Option<i64>>>,
}

impl Cache {
    fn conflicts(
        &self,
        tools: &Tools,
        catalog: &Catalog,
        base: &str,
        head: &str,
        theirs: Option<&str>,
        deadline: Instant,
    ) -> Option<Vec<String>> {
        let git_dir = catalog.project.git_dir.clone();
        let root = &catalog.project.root;
        let from = history::replay_from(tools, root, head, base, theirs, Some(deadline)).ok()?;
        let pair = (git_dir, base.to_owned(), head.to_owned(), from.clone());
        {
            let mut kept = self.conflicts.lock().unwrap();
            if let Some(at) = kept.iter().position(|(p, _)| *p == pair) {
                let found = kept.remove(at);
                let files = found.1.clone();
                kept.push(found);
                return files;
            }
        }
        let by = deadline.min(Instant::now() + PREDICT);
        // One cut short may do better next time.
        let from = from.as_deref();
        let files = history::conflicts(tools, &catalog.project, base, head, from, Some(by)).ok()?;
        let mut kept = self.conflicts.lock().unwrap();
        kept.push((pair, files.clone()));
        if kept.len() > PREDICTIONS {
            kept.remove(0);
        }
        files
    }
}

/// The history of `worktree`, with the latest turn of `session`, by
/// `deadline`. Reads git, so on a thread of the [`crate::pool::Pool`]'s.
pub(crate) fn fetch(
    shared: &Shared,
    worktree: &WorktreeRef,
    session: Option<SessionId>,
    deadline: Instant,
) -> Result<WorktreeHistory, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let git = |e: GitError| internal(e.into());
    if Instant::now() >= deadline {
        return Err(internal(
            "chasmd was too busy to read the history in time".into(),
        ));
    }
    let tools = crate::worktree::tools(shared).map_err(internal)?;
    let (catalog, at) = crate::changes::checkout(shared, worktree, deadline)?;
    let checkout = &catalog.worktrees[at];
    let dir = checkout.path.as_path();
    let by = Some(deadline);
    let rebase = history::rebase(&tools, dir, by).map_err(git)?;
    let branch = (checkout.branch_name().map(str::to_owned))
        .or_else(|| rebase.as_ref().and_then(|r| r.branch.clone()));
    let head = born(checkout.head.as_deref());
    // What the base has that a rebase brings in, until it ends.
    let before = rebase.as_ref().and_then(|r| r.before.clone());
    let target = target(shared, &tools, &catalog, at, branch.as_deref(), deadline);
    let base = base(
        &tools,
        &catalog,
        at,
        branch.as_deref(),
        target.as_ref(),
        deadline,
    )
    .map_err(internal)?;
    let tip = base.as_ref().and_then(|b| b.tip.clone());
    let main = base.as_ref().and_then(|b| b.main.clone());
    // A commit the branch started from gets no new ones to rebase onto.
    let from_commit = matches!(target, Some(Target::Commit { .. }));
    let stamp = refs_memo::stamp(shared, &tools, dir);
    let theirs = match (&base, &target) {
        (_, Some(Target::Commit { theirs, .. })) => theirs.clone(),
        (Some(base), _) => {
            upstream::unmerged(&tools, dir, &base.branch, deadline).map_err(internal)?
        }
        (None, _) => None,
    };

    let sides = || -> Result<Sides, GitError> {
        let (tip, head) = (tip.as_deref(), head.as_deref());
        let (Some(tip), Some(head)) = (tip, head) else {
            // Without a base every commit is an earlier one, and a branch
            // with no commit lacks all of its base's.
            let new = match (tip, head) {
                (Some(tip), _) => history::range(&tools, dir, tip, &[], MAX_BASE_COMMITS, by)?,
                _ => history::Range::default(),
            };
            let earlier = head
                .map(|h| history::range(&tools, dir, h, &[], MAX_EARLIER_COMMITS, by))
                .transpose()?;
            return Ok(Sides {
                new,
                earlier: earlier.unwrap_or_default(),
                ..Sides::default()
            });
        };
        // Neither's commits are the branch's own.
        let bases: Vec<&str> = ([tip].into_iter())
            .chain(main.as_deref())
            .chain(theirs.as_deref())
            .collect();
        let fork_of = |head: &str| {
            let shared = history::forks(&tools, dir, head, &bases, by)?;
            Ok::<_, GitError>(shared.and_then(|shared| {
                let start = match &target {
                    Some(target) => target.start(&shared),
                    None => shared.lines().next(),
                };
                start.map(str::to_owned)
            }))
        };
        let fork = fork_of(head)?;
        let begun = before.as_deref().unwrap_or(head);
        let begun_at = match &before {
            Some(before) => fork_of(before)?,
            None => fork.clone(),
        };
        let up_to_date = from_commit || begun_at.as_deref() == Some(tip);
        std::thread::scope(|scope| {
            let own = scope.spawn(|| match fork.as_deref() == Some(head) {
                true => Ok(history::Range::default()),
                false => history::range(&tools, dir, head, &bases, MAX_HISTORY_COMMITS, by),
            });
            let new = scope.spawn(|| match up_to_date {
                true => Ok(history::Range::default()),
                false => history::range(&tools, dir, tip, &[begun], MAX_BASE_COMMITS, by),
            });
            let earlier = begun_at
                .as_deref()
                .map(|f| history::range(&tools, dir, f, &[], MAX_EARLIER_COMMITS, by))
                .transpose();
            Ok(Sides {
                own: own.join().expect("reading commits")?,
                new: new.join().expect("reading commits")?,
                earlier: earlier?.unwrap_or_default(),
                fork: fork.clone(),
            })
        })
    };
    let last = session
        .map(|s| last_turn(shared, s, dir))
        .transpose()
        .map_err(|e| internal(e.to_string()))?
        .flatten();

    let read = std::thread::scope(|scope| {
        let sides = scope.spawn(|| {
            let key = SidesKey {
                dir: dir.to_owned(),
                tip: tip.clone(),
                main: main.clone(),
                theirs: theirs.clone(),
                head: head.clone(),
                before: before.clone(),
            };
            shared.refs.sides.get(stamp, key, sides)
        });
        let remote = scope.spawn(|| match (&branch, &head) {
            (Some(branch), Some(head)) => {
                let base = base.as_ref().map(|b| b.branch.as_str());
                history::remote(&tools, dir, branch, base, head, by)
            }
            _ => Ok(None),
        });
        let conflicts = scope.spawn(|| match (&tip, &head) {
            (Some(tip), Some(head)) if from_commit || tip == head => Some(Vec::new()),
            (Some(tip), Some(head)) => {
                let theirs = theirs.as_deref();
                (shared.histories).conflicts(&tools, &catalog, tip, head, theirs, deadline)
            }
            _ => None,
        });
        let stopped = scope.spawn(|| rebase.map(|r| stopped(&tools, dir, r, by)).transpose());
        let target = target.as_ref();
        let totals = totals(
            shared,
            &tools,
            (&catalog, at),
            target,
            session,
            last,
            deadline,
        );
        Ok::<_, GitError>((
            sides.join().expect("reading commits")?,
            remote.join().expect("reading the remote")?,
            conflicts.join().expect("predicting conflicts"),
            stopped.join().expect("reading the rebase")?,
            totals,
        ))
    });
    let (sides, remote, conflicts, mut rebase, totals) = read.map_err(git)?;

    let shallow = history::shallow(&catalog.project);
    let wire = |c: Commit| commit(c, &shallow);
    let mut out = WorktreeHistory {
        head,
        branch,
        commits: sides.own.commits.into_iter().map(wire).collect(),
        total: sides.own.total as u32,
        earlier_more: sides.earlier.total > sides.earlier.commits.len() as u64,
        earlier: sides.earlier.commits.into_iter().map(wire).collect(),
        everything: totals.everything,
        uncommitted: totals.uncommitted,
        last_turn: totals.last_turn,
        ..WorktreeHistory::default()
    };
    // A shallow clone's oldest commit has earlier ones, only not here.
    out.earlier_more |= out.earlier.last().is_some_and(|c| c.cut_off);
    out.base = base.map(|b| {
        let conflicts_total = conflicts.as_ref().map_or(0, Vec::len) as u32;
        HistoryBase {
            name: b.name,
            tip: b.tip,
            fork: sides.fork,
            new: sides.new.commits.into_iter().map(wire).collect(),
            new_total: sides.new.total as u32,
            conflicts: conflicts.map(|mut files| {
                files.truncate(MAX_CONFLICTS);
                files
            }),
            conflicts_total,
        }
    });
    if let Some(remote) = remote {
        // Its commits are the last ones of HEAD's line.
        let line = match out.base {
            Some(_) => &mut out.commits,
            None => &mut out.earlier,
        };
        for commit in line.iter_mut().skip(remote.unpushed as usize) {
            commit.pushed = true;
        }
        out.remote = Some(HistoryRemote {
            remote: remote.remote,
            branch: remote.branch,
            commit: remote.commit,
            ahead: remote.ahead as u32,
            behind: remote.behind as u32,
            rewritten: remote.rewritten,
        });
    }
    let fork = out.base.as_ref().and_then(|b| b.fork.clone());
    let mut line: Vec<&mut HistoryCommit> = Vec::new();
    line.extend(&mut out.commits);
    if out.base.is_none() {
        line.extend(&mut out.earlier);
    }
    if let Some(rebase) = &mut rebase {
        line.extend(&mut rebase.commit);
        line.extend(&mut rebase.todo);
    }
    out.turns =
        place_all(shared, &tools, dir, line, fork.as_deref(), deadline).map_err(internal)?;
    out.rebase = rebase;
    Ok(out)
}

/// The commits of HEAD and its base.
#[derive(Clone, Default)]
pub(crate) struct Sides {
    own: history::Range,
    new: history::Range,
    earlier: history::Range,
    fork: Option<String>,
}

/// `head` as `git worktree list` tells it, unless the branch has no commit.
fn born(head: Option<&str>) -> Option<String> {
    head.filter(|h| h.bytes().any(|b| b != b'0'))
        .map(str::to_owned)
}

struct Base {
    name: String,
    tip: Option<String>,
    /// The branch whose remote's copy counts as the base's too.
    branch: String,
    /// That branch's commit, if the base is a commit.
    main: Option<String>,
}

/// What `branch` of the worktree at `at` is compared with, if that is known.
fn target(
    shared: &Shared,
    tools: &Tools,
    catalog: &Catalog,
    at: usize,
    branch: Option<&str>,
    deadline: Instant,
) -> Option<Target> {
    crate::changes::target(shared, tools, catalog, at, Some(branch?), deadline)
        .ok()
        .flatten()
}

/// What the worktree at `at` is compared with, the same as
/// [`ChangeScope::Branch`] is: `target`, `branch`'s, else what the main
/// checkout is on.
fn base(
    tools: &Tools,
    catalog: &Catalog,
    at: usize,
    branch: Option<&str>,
    target: Option<&Target>,
    deadline: Instant,
) -> Result<Option<Base>, String> {
    if at == 0 {
        return Ok(None);
    }
    let main = &catalog.worktrees[0];
    let tip_of = |name: &str| {
        let root = &catalog.project.root;
        history::commit(tools, root, &format!("refs/heads/{name}"), Some(deadline))
    };
    let (name, tip) = match target {
        Some(Target::Commit {
            oid, name, main, ..
        }) => {
            let main_tip = tip_of(main)?;
            return Ok(Some(Base {
                name: name.clone(),
                tip: oid.clone().or_else(|| main_tip.clone()),
                branch: main.clone(),
                main: main_tip,
            }));
        }
        Some(Target::Branch(name)) if main.branch_name() != Some(name) => {
            (name.clone(), tip_of(name)?)
        }
        _ => {
            let tip = born(main.head.as_deref());
            let short = || tip.as_deref().and_then(|t| t.get(..7)).unwrap_or("HEAD");
            let name = main.branch_name().unwrap_or_else(short).to_owned();
            (name, tip)
        }
    };
    Ok((branch != Some(name.as_str())).then(|| Base {
        branch: name.clone(),
        name,
        tip,
        main: None,
    }))
}

/// The commits `hashes` name in the repository of `worktree`, by
/// `deadline`. Reads git, so on a thread of the [`crate::pool::Pool`]'s.
pub(crate) fn named(
    shared: &Shared,
    worktree: &WorktreeRef,
    hashes: &[String],
    deadline: Instant,
) -> Result<Vec<Option<HistoryCommit>>, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    if hashes.len() > MAX_NAMED_COMMITS {
        return Err(FetchError::InvalidInput {
            message: format!("more than {MAX_NAMED_COMMITS} hashes"),
        });
    }
    // Each is a line git reads, so nothing else may be in one.
    let is_hash = |h: &String| {
        (4..=64).contains(&h.len()) && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    if !hashes.iter().all(is_hash) {
        return Err(FetchError::InvalidInput {
            message: "not a commit's hash".into(),
        });
    }
    let tools = crate::worktree::tools(shared).map_err(internal)?;
    let (catalog, at) = crate::changes::checkout(shared, worktree, deadline)?;
    let dir = catalog.worktrees[at].path.as_path();
    let found = history::lookup(&tools, dir, hashes, deadline).map_err(|e| internal(e.into()))?;
    // The answer stays well under a frame.
    let mut room = NAMED_BODY_BYTES;
    let commits = found.into_iter().map(|c| {
        let mut c = commit(c?, &HashSet::new());
        match room.checked_sub(c.body.len()) {
            Some(left) => room = left,
            None => (c.body, c.body_cut) = (String::new(), true),
        }
        Some(c)
    });
    Ok(commits.collect())
}

fn commit(c: Commit, shallow: &HashSet<String>) -> HistoryCommit {
    HistoryCommit {
        cut_off: shallow.contains(&c.oid),
        oid: c.oid,
        parents: c.parents,
        subject: c.subject,
        body: c.body,
        body_cut: c.body_cut,
        author: c.author,
        authored_ms: c.authored_ms,
        committed_ms: c.committed_ms,
        turn: None,
        pushed: false,
    }
}

fn stopped(
    tools: &Tools,
    dir: &Path,
    rebase: history::Rebase,
    deadline: Option<Instant>,
) -> Result<StoppedRebase, GitError> {
    let (conflicts, conflicts_total) = history::conflicted(tools, dir, MAX_CONFLICTS, deadline)?;
    // The next to be done are kept when there are too many.
    let mut oids: Vec<String> = rebase
        .todo
        .iter()
        .take(MAX_HISTORY_COMMITS)
        .cloned()
        .collect();
    oids.reverse();
    let none = HashSet::new();
    let stopped = rebase.commit.as_slice();
    let mut commit_ = history::named(tools, dir, stopped, deadline)?;
    let paths: Vec<&str> = conflicts.iter().map(|c| c.path.as_str()).collect();
    let unresolved = chasm_worktree::rebase::unresolved_of(tools, dir, &paths)?;
    Ok(StoppedRebase {
        onto: rebase.onto,
        before: rebase.before,
        commit: commit_.pop().map(|c| commit(c, &none)),
        applied: rebase.applied,
        done: rebase.done as u32,
        left: rebase.todo.len() as u32,
        todo: (history::named(tools, dir, &oids, deadline)?.into_iter())
            .map(|c| commit(c, &none))
            .collect(),
        conflicts: conflicts
            .into_iter()
            .map(|c| ConflictedFile {
                resolved: !unresolved.contains(&c.path),
                path: c.path,
                markers: c.markers,
            })
            .collect(),
        conflicts_total: conflicts_total as u32,
    })
}

#[derive(Default)]
struct Totals {
    everything: Option<DiffStat>,
    uncommitted: Option<DiffStat>,
    last_turn: Option<LastTurn>,
}

/// What the scopes above the commits come to, each from where
/// [`crate::changes`] starts it. What can't be read is left out.
fn totals(
    shared: &Shared,
    tools: &Tools,
    (catalog, at): (&Catalog, usize),
    target: Option<&Target>,
    session: Option<SessionId>,
    last: Option<LastTurn>,
    deadline: Instant,
) -> Totals {
    let dir = catalog.worktrees[at].path.as_path();
    let steps = shared.steps.count(dir);
    let ends = |scope: &ChangeScope| {
        crate::changes::ends(shared, tools, (catalog, at), scope, deadline, steps)
    };
    let mut out = Totals::default();
    let mut turn_from = None;
    if let (Some(session), Some(mut last)) = (session, last) {
        let prompt = last.prompt;
        match ends(&ChangeScope::Turn { session, prompt }) {
            // A prompt a rewind discarded since ended it.
            Ok(Ok(crate::changes::Ends {
                from,
                to: End::Tree(to),
                ..
            })) => {
                let shown = changes::Whitespace::Shown;
                let to = End::Tree(to);
                last.changed = changes::files(tools, dir, &from, &to, shown, deadline)
                    .ok()
                    .map(|list| sum(&list));
            }
            Ok(Ok(found)) => turn_from = Some(found.from),
            Ok(Err(why)) => last.unavailable = Some(why),
            Err(_) => last.unavailable = Some("it couldn't be read".to_owned()),
        }
        out.last_turn = Some(last);
    }
    // `Branch` starts there too, its target found already.
    let uncommitted = ends(&ChangeScope::Uncommitted {});
    let uncommitted = uncommitted.ok().and_then(Result::ok).map(|e| e.from);
    let everything = (uncommitted.as_ref()).and_then(|_| {
        crate::changes::branch_base(shared, tools, catalog, at, target, deadline).ok()
    });
    let froms = [everything, uncommitted, turn_from];
    let asked: Vec<&str> = froms.iter().flatten().map(String::as_str).collect();
    let read = changes::totals(tools, dir, &asked, deadline).ok().flatten();
    let mut read = read.unwrap_or_default().into_iter().map(|s| DiffStat {
        files: s.files,
        added: s.added,
        deleted: s.deleted,
    });
    let [everything, uncommitted, turn] =
        froms.map(|from| from.is_some().then(|| read.next()).flatten());
    out.everything = everything;
    out.uncommitted = uncommitted;
    if let (Some(turn), Some(last)) = (turn, &mut out.last_turn) {
        last.changed = Some(turn);
    }
    out
}

fn sum(list: &changes::FileList) -> DiffStat {
    let mut stat = DiffStat {
        files: (list.files.len() + list.omitted) as u64,
        ..DiffStat::default()
    };
    for (added, deleted) in list.files.iter().filter_map(|f| f.lines) {
        stat.added += added;
        stat.deleted += deleted;
    }
    stat
}

/// The title of prompt `action`, as its chat shows it.
fn title(db: &rusqlite::Connection, action: &str) -> rusqlite::Result<String> {
    let sent: Option<(String, String)> = db
        .prepare_cached("SELECT text, attachments FROM prompts WHERE action_id = ?1")?
        .query_row([action], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(sent
        .and_then(|(text, attachments)| {
            let attachments: Vec<chasm_model::Attachment> =
                serde_json::from_str(&attachments).unwrap_or_default();
            chasm_model::prompt_title_with(&text, &attachments)
        })
        .unwrap_or_default())
}

/// The prompt that started the latest turn of `session` a rewind hasn't
/// discarded, unless its files were kept in another worktree.
fn last_turn(
    shared: &Shared,
    session: SessionId,
    dir: &Path,
) -> rusqlite::Result<Option<LastTurn>> {
    let session = session.to_string();
    shared.with_db(|db| {
        let found: Option<(String, i64, Option<String>)> = db
            .prepare_cached(
                "SELECT action_id, created_at, top FROM turn_checkpoints c \
                 WHERE session_id = ?1 AND started AND NOT EXISTS \
                   (SELECT 1 FROM session_rewinds r, json_each(r.discarded) d \
                    WHERE r.session_id = ?1 AND d.value = c.action_id) \
                 ORDER BY created_at DESC, action_id DESC LIMIT 1",
            )?
            .query_row([&session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((action, at_ms, top)) = found else {
            return Ok(None);
        };
        if top.is_some_and(|top| !crate::changes::same(Path::new(&top), dir)) {
            return Ok(None);
        }
        let Ok(prompt) = action.parse::<ActionId>() else {
            return Ok(None);
        };
        Ok(Some(LastTurn {
            prompt,
            title: title(db, &action)?,
            at_ms,
            changed: None,
            unavailable: None,
        }))
    })
}

/// A turn that ran in the worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Turn {
    session: String,
    prompt: String,
    /// When its prompt was readied.
    start: i64,
    /// The session's next prompt to start a turn, and when.
    next: Option<(String, i64)>,
}

/// The turns of every session with checkpoints in the worktree at `dir`.
fn turns(shared: &Shared, dir: &Path) -> rusqlite::Result<Vec<Turn>> {
    type Row = (String, String, Option<String>, i64);
    let rows: Vec<Row> = shared.with_db(|db| {
        let tops: Vec<String> = db
            .prepare_cached("SELECT DISTINCT top FROM turn_checkpoints WHERE top IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut rows = Vec::new();
        for top in tops
            .iter()
            .filter(|t| crate::changes::same(Path::new(t), dir))
        {
            let mut read = db.prepare_cached(
                "SELECT session_id, action_id, top, created_at FROM turn_checkpoints \
                 WHERE started AND session_id IN \
                   (SELECT session_id FROM turn_checkpoints WHERE top = ?1) \
                 ORDER BY session_id, created_at, action_id",
            )?;
            let found =
                read.query_map([top], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            for row in found {
                rows.push(row?);
            }
        }
        Ok::<_, rusqlite::Error>(rows)
    })?;
    // A turn whose checkpoint failed has no worktree of its own: it is the
    // one of the turns around it, if they agree.
    let here = |i: usize| {
        let session = &rows[i].0;
        let is = |top: &String| crate::changes::same(Path::new(top), dir);
        match &rows[i].2 {
            Some(top) => is(top),
            None => {
                let top = |r: &'_ Row| r.2.clone().filter(|_| r.0 == *session);
                let before = rows[..i].iter().rev().find_map(top);
                let after = rows[i + 1..].iter().find_map(top);
                let known: Vec<String> = before.into_iter().chain(after).collect();
                !known.is_empty() && known.iter().all(is)
            }
        }
    };
    Ok((0..rows.len())
        .filter(|&i| here(i))
        .map(|i| Turn {
            session: rows[i].0.clone(),
            prompt: rows[i].1.clone(),
            start: rows[i].3,
            next: rows
                .get(i + 1)
                .filter(|n| n.0 == rows[i].0)
                .map(|n| (n.1.clone(), n.3)),
        })
        .collect())
}

/// A turn by its session and prompt.
type TurnKey = (String, String);

/// When the agent last worked in each of `turns`; `None` if its timeline
/// doesn't say, as for a turn a rewind discarded. Each session is asked once
/// for all of its turns, and the sessions together: a worktree's agents may
/// have had hundreds.
fn worked_until(shared: &Shared, turns: &[Turn]) -> HashMap<TurnKey, Option<i64>> {
    let mut sessions: HashMap<&str, Vec<&Turn>> = HashMap::new();
    for turn in turns {
        sessions.entry(&turn.session).or_default().push(turn);
    }
    std::thread::scope(|scope| {
        let reads: Vec<_> = (sessions.into_iter())
            .map(|(session, turns)| scope.spawn(move || session_worked(shared, session, &turns)))
            .collect();
        (reads.into_iter())
            .flat_map(|read| read.join().expect("reading the turns' ends"))
            .collect()
    })
}

/// [`worked_until`] for `turns` of one `session`.
fn session_worked(shared: &Shared, session: &str, turns: &[&Turn]) -> Vec<(TurnKey, Option<i64>)> {
    let key = |turn: &Turn| (turn.session.clone(), turn.prompt.clone());
    let mut out = Vec::with_capacity(turns.len());
    let mut unread = Vec::new();
    for &turn in turns {
        let kept = || {
            shared
                .histories
                .ends
                .lock()
                .unwrap()
                .get(&key(turn))
                .copied()
        };
        let end = match turn.next {
            Some(_) => kept(),
            None => (shared.engine().live(session).ok())
                .filter(|live| matches!(live.turn, TurnState::Running { .. }))
                .map(|_| Some(now_ms())),
        };
        match end {
            Some(end) => out.push((key(turn), end)),
            None => unread.push(turn),
        }
    }
    let spans: Vec<_> = (unread.iter())
        .map(|t| (t.start, t.next.as_ref().map_or(i64::MAX, |(_, at)| *at)))
        .collect();
    let Ok(found) = shared.engine().last_work(session, &spans) else {
        out.extend(unread.into_iter().map(|turn| (key(turn), None)));
        return out;
    };
    let mut ends = shared.histories.ends.lock().unwrap();
    for (turn, end) in unread.into_iter().zip(found) {
        if turn.next.is_some() {
            if ends.len() >= ENDS {
                ends.clear();
            }
            ends.insert(key(turn), end);
        }
        out.push((key(turn), end));
    }
    out
}

/// Items before a turn's end looked at for the agent's work.
const BEFORE_END: u64 = 64;

/// When the last item of a turn from `start` until `until` was seen, in a
/// timeline read by `page`, which gives up to so many items after a place
/// in it. A long session's isn't read whole: items follow each other in
/// time, so the end is found by halves.
pub(crate) fn last_work<E>(
    page: impl Fn(Option<ItemSeq>, usize) -> Result<Vec<(ItemSeq, chasm_model::Item)>, E>,
    start: i64,
    until: i64,
) -> Result<Option<i64>, E> {
    let after = |at: u64| at.checked_sub(1).map(ItemSeq);
    // Whether the turn is over at place `at`.
    let over = |at: u64| -> Result<bool, E> {
        Ok(page(after(at), 1)?
            .first()
            .is_none_or(|(_, i)| i.at_ms >= until))
    };
    let (mut low, mut high) = (0u64, 1024u64);
    while !over(high)? {
        low = high;
        high *= 2;
    }
    while low < high {
        let middle = low + (high - low) / 2;
        match over(middle)? {
            true => high = middle,
            false => low = middle + 1,
        }
    }
    let mut last = None;
    let mut at = low.saturating_sub(BEFORE_END);
    while at < low {
        let items = page(after(at), (low - at) as usize)?;
        let Some((seq, _)) = items.last() else { break };
        at = seq.0 + 1;
        last = (items.iter())
            .filter(|(_, i)| i.turn.is_some() && (start..until).contains(&i.at_ms))
            .map(|(_, i)| i.at_ms)
            .chain(last)
            .max();
    }
    Ok(last)
}

/// What HEADs say of a commit: `Some(true)` if HEAD had it then, `None` if
/// it isn't known.
struct Heads<'a> {
    /// HEAD at the start of each turn, by session and prompt; `None` with
    /// no commit yet.
    at: HashMap<(&'a str, &'a str), Option<String>>,
    had: HashMap<String, Option<HashSet<&'a str>>>,
}

impl Heads<'_> {
    fn had(&self, session: &str, prompt: &str, oid: &str) -> Option<bool> {
        match self.at.get(&(session, prompt))? {
            None => Some(false),
            Some(head) => Some(self.had.get(head)?.as_ref()?.contains(oid)),
        }
    }
}

/// The turn of `turns` commit `c` was made in. `end` is when each was last
/// worked in.
fn place(
    c: &HistoryCommit,
    turns: &[Turn],
    end: impl Fn(&Turn) -> Option<i64>,
    had: impl Fn(&str, &str, &str) -> Option<bool>,
) -> Option<usize> {
    let once = c.authored_ms == c.committed_ms;
    let mut made = turns.iter().enumerate().filter(|(_, t)| {
        // Commits are dated by the second.
        within(c, t)
            && end(t).is_some_and(|end| c.authored_ms <= end)
            && !(once && had(&t.session, &t.prompt, &c.oid) == Some(true))
            && !(once
                && t.next
                    .as_ref()
                    .is_some_and(|(next, _)| had(&t.session, next, &c.oid) == Some(false)))
    });
    let (at, _) = made.next()?;
    made.next().is_none().then_some(at)
}

/// Whether `c` was first made between `t`'s prompt and the next.
fn within(c: &HistoryCommit, t: &Turn) -> bool {
    c.authored_ms + 999 >= t.start && t.next.as_ref().is_none_or(|(_, at)| c.authored_ms <= *at)
}

/// Gives each of `commits` its turn, and returns the turns they are of.
fn place_all(
    shared: &Shared,
    tools: &Tools,
    dir: &Path,
    mut commits: Vec<&mut HistoryCommit>,
    fork: Option<&str>,
    deadline: Instant,
) -> Result<Vec<HistoryTurn>, String> {
    let mut turns = turns(shared, dir).map_err(|e| e.to_string())?;
    // Only those a commit was made in the time of are looked into.
    turns.retain(|t| commits.iter().any(|c| within(c, t)));
    if turns.is_empty() {
        return Ok(Vec::new());
    }
    let sessions: HashSet<&str> = turns.iter().map(|t| t.session.as_str()).collect();
    let prefixes: Vec<String> = (sessions.iter())
        .map(|s| crate::checkpoints::prefix(s))
        .collect();
    let refs = chasm_worktree::checkpoint::heads(tools, dir, &prefixes, Some(deadline))?;
    let mut at = HashMap::new();
    for turn in &turns {
        for prompt in [Some(&turn.prompt), turn.next.as_ref().map(|(p, _)| p)]
            .into_iter()
            .flatten()
        {
            let name = crate::checkpoints::reference(&turn.session, prompt);
            if let Some(head) = refs.get(&name) {
                at.insert((turn.session.as_str(), prompt.as_str()), head.clone());
            }
        }
    }
    let mut tips: Vec<String> = at.values().flatten().cloned().collect();
    tips.sort();
    tips.dedup();
    let graph = Graph::read(tools, dir, &tips, fork, Some(deadline))?;
    let had = (tips.into_iter())
        .map(|tip| {
            let of = graph.of(&tip);
            (tip, of)
        })
        .collect();
    let heads = Heads { at, had };
    let ends = worked_until(shared, &turns);
    let end = |t: &Turn| *ends.get(&(t.session.clone(), t.prompt.clone()))?;

    let mut used: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    for commit in &mut commits {
        let Some(at) = place(commit, &turns, end, |s, p, oid| heads.had(s, p, oid)) else {
            continue;
        };
        let index = match used.iter().position(|&u| u == at) {
            Some(index) => index,
            None => {
                let Some(turn) = shown(shared, &turns[at]).map_err(|e| e.to_string())? else {
                    continue;
                };
                used.push(at);
                out.push(turn);
                used.len() - 1
            }
        };
        commit.turn = Some(index as u32);
    }
    Ok(out)
}

/// `turn` as a client shows it.
fn shown(shared: &Shared, turn: &Turn) -> rusqlite::Result<Option<HistoryTurn>> {
    shared.with_db(|db| {
        let harness: Option<String> = db
            .prepare_cached("SELECT harness FROM sessions WHERE session_id = ?1")?
            .query_row(params![turn.session], |r| r.get(0))
            .optional()?;
        let agent = harness.and_then(|h| Harness::parse(&h));
        let ids = (turn.session.parse::<SessionId>(), turn.prompt.parse());
        let (Some(agent), (Ok(session), Ok(prompt))) = (agent, ids) else {
            return Ok(None);
        };
        Ok(Some(HistoryTurn {
            session,
            prompt,
            title: title(db, &turn.prompt)?,
            agent,
            at_ms: turn.start,
        }))
    })
}
