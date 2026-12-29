//! What the git tool writes to a worktree ([`GitAct`]), and rebases that
//! set uncommitted changes aside. An update that puts a branch's own commits
//! on top of its remote's is one of those, but is never left stopped: what
//! can't go on is taken back.
//!
//! What takes changes out of the files keeps them first, under refs of
//! [`changeset::PREFIX`] named by the action, and has a `git_ops` row that
//! outlives it: a discard's until it is undone, a rebase's for its undo and
//! for changes that didn't go back. Before a write touches anything it sets
//! the row's `running`, with the step it is at; the row settles in the
//! transaction that stores the action's receipt. A row still running when
//! chasmd starts was cut short: [`recover`] finishes it before any action
//! is taken, so none finds a worktree half written. What had only begun
//! setting changes aside puts them back instead, and gets no receipt, so
//! the action sent again is decided anew.
//!
//! Every write but a push holds the worktree ([`Hold`]) and refuses while
//! an agent works there, unless an update was told to go on. A push names the commits on both sides, so
//! nothing else done in the worktree can change what it does.

use chasm_catalog::changes::{End, Patch, Whitespace};
use chasm_protocol::{
    Discard, GitAct, GitDone, GitRefused, GitState, MAX_CHANGED_FILES, PushRefused, Returned,
    SeenFile, SeenRebase, SeenRemote, SetAside, UpdateRefused, WorktreeRef,
};
use chasm_worktree::changeset::{self, Change, Dirty, HunkRef, Kept, Kind, PutError, Scan, Side};
use chasm_worktree::hooks::{FailKind, StepCtx};
use chasm_worktree::{fetch, history, land as landing, merge, publish, rebase as rebasing};

use super::land::{Hold, agent_at_work_or_starting, busy_with, check_failed, located};
use super::*;

/// How long, in ms, what can be put back is kept. Changes a rebase set
/// aside that never went back are kept for good.
const KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// How long a push may run.
const PUSH_TIMEOUT: Duration = Duration::from_secs(600);

/// How long git may take to count a branch's commits.
const COUNT: Duration = Duration::from_secs(60);

/// How long an update may take to put a branch's commits on top of others,
/// which runs the user's hooks and signs as they set it up.
fn on_top_limit() -> Duration {
    chasm_core::test_time::or_env("CHASM_TEST_UPDATE_REBASE_MS", Duration::from_secs(300))
}

type Done = Result<Created, Rejection>;

/// A `git_ops` row.
#[derive(Clone, Debug)]
struct Row {
    id: ActionId,
    top: PathBuf,
    git_dir: PathBuf,
    state: State,
    running: Option<Running>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum State {
    Discard { branch: Option<String>, files: u32 },
    Rebase(Rebase),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Rebase {
    /// None for a detached HEAD's.
    branch: Option<String>,
    before: String,
    /// What it goes onto, as it was named, and its commit.
    onto: String,
    target: String,
    /// HEAD once it was done; none if it wasn't, or not by chasmd.
    after: Option<String>,
    aside: Aside,
    /// Of an update, how many commits it brings. It is never left stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    update: Option<u64>,
}

/// The uncommitted changes a rebase found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Aside {
    None {},
    Kept {},
    Back {},
}

/// The write under way on a row.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Running {
    action: ActionId,
    /// Of its payload, for its receipt.
    hash: Vec<u8>,
    step: Step,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Step {
    Discard,
    UndoDiscard,
    SetAside,
    /// git rebases, from the start or going on.
    Rebase,
    /// The last step of a rebase.
    PutBackLast,
    /// Asked for by itself.
    PutBack,
    Abort,
    UndoRebase,
}

impl Row {
    fn reference(&self, what: &str) -> String {
        format!("{}{}-{what}", changeset::PREFIX, self.id)
    }

    fn rebase(&self) -> Option<&Rebase> {
        match &self.state {
            State::Rebase(rebase) => Some(rebase),
            State::Discard { .. } => None,
        }
    }

    fn rebase_mut(&mut self) -> &mut Rebase {
        match &mut self.state {
            State::Rebase(rebase) => rebase,
            State::Discard { .. } => unreachable!("a rebase's row"),
        }
    }
}

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    fn bad(e: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    }
    let running: Option<String> = r.get(4)?;
    Ok(Row {
        id: (r.get::<_, String>(0)?.parse()).map_err(|e: String| bad(std::io::Error::other(e)))?,
        top: r.get::<_, String>(1)?.into(),
        git_dir: r.get::<_, String>(2)?.into(),
        state: serde_json::from_str(&r.get::<_, String>(3)?).map_err(bad)?,
        running: (running.map(|r| serde_json::from_str(&r)).transpose()).map_err(bad)?,
    })
}

/// The rows `filter` names, the latest first.
fn select(
    db: &Connection,
    filter: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Row>> {
    db.prepare(&format!(
        "SELECT action_id, top, git_dir, state, running FROM git_ops WHERE {filter} \
         ORDER BY action_id DESC"
    ))?
    .query_map(params, read_row)?
    .collect()
}

fn save(db: &Connection, row: &Row) -> rusqlite::Result<()> {
    let json = |e: serde_json::Error| rusqlite::Error::ToSqlConversionFailure(Box::new(e));
    let kind = match row.state {
        State::Discard { .. } => "discard",
        State::Rebase(_) => "rebase",
    };
    db.execute(
        "INSERT INTO git_ops (action_id, kind, top, git_dir, state, created_at, running) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT (action_id) DO UPDATE SET state = excluded.state, running = excluded.running",
        params![
            row.id.to_string(),
            kind,
            row.top.to_string_lossy(),
            row.git_dir.to_string_lossy(),
            serde_json::to_string(&row.state).map_err(json)?,
            now_ms(),
            (row.running.as_ref().map(serde_json::to_string).transpose()).map_err(json)?,
        ],
    )
    .map(drop)
}

/// The rejection of a check that failed.
fn failed(message: impl Into<String>) -> Rejection {
    reason(check_failed(message.into(), None))
}

fn reason(result: ActResult) -> Rejection {
    match result {
        ActResult::Rejected { reason } => reason,
        ActResult::Done { .. } => unreachable!("only rejections come here"),
    }
}

fn changed(what: Vec<String>) -> Rejection {
    Rejection::Git(GitRefused::Changed { what })
}

fn put_failed(e: PutError) -> Rejection {
    match e {
        PutError::Moved(paths) => changed(paths),
        PutError::AsWere(message) | PutError::Unfinished(message) => failed(message),
    }
}

fn count(n: usize) -> u32 {
    n.try_into().unwrap_or(u32::MAX)
}

/// A write to one worktree.
struct Work<'a> {
    shared: &'a Shared,
    tools: Tools,
    top: PathBuf,
    git_dir: PathBuf,
    action: ActionId,
    hash: Vec<u8>,
}

impl Work<'_> {
    fn scan(&self) -> Result<Scan, Rejection> {
        changeset::scan(&self.tools, &self.top).map_err(|e| failed(e.message))
    }

    /// Fails while a merge or rebase is under way.
    fn idle(&self) -> Result<(), Rejection> {
        match landing::operation_under_way(&self.tools, &self.top).map_err(failed)? {
            Some(marker) => Err(failed(format!("it has a {marker} operation in progress"))),
            None => Ok(()),
        }
    }

    fn load(&self, row: &Row, what: &str) -> Result<Kept, String> {
        let reference = row.reference(what);
        changeset::load(&self.tools, &self.top, &reference)?
            .ok_or_else(|| format!("{reference}, which kept the changes, is gone"))
    }

    fn kept(&self, row: &Row, what: &str) -> Result<bool, String> {
        Ok(changeset::load(&self.tools, &self.top, &row.reference(what))?.is_some())
    }

    fn forget(&self, row: &Row, what: &str) {
        let _ = changeset::forget(&self.tools, &self.top, &row.reference(what));
    }

    /// Records that this action is at `step` of `row`, before it touches
    /// anything.
    fn at(&self, row: &mut Row, step: Step) -> Result<(), Rejection> {
        row.running = Some(Running {
            action: self.action,
            hash: self.hash.clone(),
            step,
        });
        (self.shared.with_db(|db| save(db, row))).map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })
    }

    /// Settles `row`, or deletes it, with the action's receipt.
    fn settle(&self, mut row: Row, keep: bool, done: Done) -> Done {
        row.running = None;
        let result = match &done {
            Ok(created) => ActResult::Done {
                created: Some(created.clone()),
                draft_rev: None,
            },
            Err(reason) => rejected(reason.clone()),
        };
        let stored = self.settle_row(&row, keep, Some(&result));
        if let Err(e) = stored {
            // It stays running: the next chasmd finds it done and settles it.
            eprintln!("chasmd: cannot record the end of {}: {e}", self.action);
        }
        done
    }

    fn settle_row(
        &self,
        row: &Row,
        keep: bool,
        result: Option<&ActResult>,
    ) -> rusqlite::Result<()> {
        let mut db = self.shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match keep {
            true => save(&tx, row)?,
            false => {
                tx.execute(
                    "DELETE FROM git_ops WHERE action_id = ?1",
                    [row.id.to_string()],
                )?;
            }
        }
        if let Some(result) = result.filter(|r| !command::retryable(r))
            && command::receipt(&tx, self.action, &self.hash)?.is_none()
        {
            command::store_receipt(&tx, self.action, &self.hash, result)?;
        }
        tx.commit()
    }

    fn row(&self, state: State) -> Row {
        Row {
            id: self.action,
            top: self.top.clone(),
            git_dir: self.git_dir.clone(),
            state,
            running: None,
        }
    }

    /// The row of `id` in this worktree.
    fn find(&self, id: ActionId) -> Result<Row, Rejection> {
        let top = self.top.to_string_lossy();
        (self.shared)
            .with_db(|db| {
                select(
                    db,
                    "action_id = ?1 AND top = ?2",
                    params![id.to_string(), top],
                )
            })
            .map_err(|e| Rejection::Internal {
                message: e.to_string(),
            })?
            .pop()
            .ok_or(Rejection::NotFound {})
    }

    fn discard(&self, head: Option<&str>, branch: Option<&str>, what: &Discard) -> Done {
        self.idle()?;
        let scan = self.scan()?;
        if scan.head.as_deref() != head || scan.branch.as_deref() != branch {
            return Err(changed(vec!["HEAD".into()]));
        }
        let files = picked(&scan, what)?;
        if files.is_empty() {
            return Err(failed("there are no changes to discard"));
        }
        let mut changes =
            changeset::to_head(&self.tools, &self.top, head, &files).map_err(failed)?;
        if let Discard::Hunk { old_path, hunk, .. } = what {
            let change = changes.pop().expect("one file");
            changes.push(self.hunk(&scan, files[0], change, old_path.as_deref(), hunk)?);
        }
        // What was read is what was seen.
        let again = self.scan()?;
        let mut moved: Vec<String> = (files.iter())
            .filter(|f| again.file(&f.path) != Some(f))
            .map(|f| f.path.clone())
            .collect();
        if again.head != scan.head || again.branch != scan.branch {
            moved.push("HEAD".into());
        }
        if !moved.is_empty() {
            return Err(changed(moved));
        }

        let files = count(changes.len());
        let mut row = self.row(State::Discard {
            branch: scan.branch,
            files,
        });
        self.at(&mut row, Step::Discard)?;
        crate::kill_point("git-begun");
        let reference = row.reference("discard");
        let kept = changeset::keep(
            &self.tools,
            &self.top,
            &reference,
            changes,
            None,
            &[],
            now_ms(),
        );
        let kept = match kept {
            Ok(kept) => kept,
            Err(e) => {
                self.forget(&row, "discard");
                return self.settle(row, false, Err(failed(e.message)));
            }
        };
        crate::kill_point("git-kept");
        match changeset::put(&self.tools, &self.top, &kept, Side::After) {
            Ok(()) => {
                crate::kill_point("git-put");
                self.settle(row, true, Ok(Created::Git(GitDone::Discarded { files })))
            }
            // Both sides are kept, for an undo to put back.
            Err(e @ PutError::Unfinished(_)) => self.settle(row, true, Err(put_failed(e))),
            Err(e) => {
                self.forget(&row, "discard");
                self.settle(row, false, Err(put_failed(e)))
            }
        }
    }

    /// `change`, of `file`, ending with only `hunk` taken back, if the
    /// file's patch has it.
    fn hunk(
        &self,
        scan: &Scan,
        file: &Dirty,
        change: Change,
        old_path: Option<&str>,
        hunk: &chasm_model::Hunk,
    ) -> Result<Change, Rejection> {
        let moved = || changed(vec![file.path.clone()]);
        let Some(head) = scan.head.as_deref() else {
            return Err(failed("there is no commit yet; discard the whole file"));
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        let patch = chasm_catalog::changes::patch(
            &self.tools,
            &self.top,
            head,
            &End::Live,
            &file.path,
            old_path,
            Whitespace::Shown,
            deadline,
        )
        .map_err(failed)?;
        let Patch::Hunks { hunks, .. } = patch else {
            return Err(moved());
        };
        let there = hunks.iter().any(|h| {
            (h.old_start, h.new_start, &h.lines) == (hunk.old_start, hunk.new_start, &hunk.lines)
        });
        if !there {
            return Err(moved());
        }
        // The only hunk of an added or a deleted file is all of it.
        let added = file.head.is_none() && old_path.is_none();
        if added || matches!(change.before.file, changeset::File::Absent {}) {
            return Ok(change);
        }
        let hunk = HunkRef {
            old_start: hunk.old_start,
            new_start: hunk.new_start,
            lines: &hunk.lines,
        };
        changeset::without_hunk(&self.tools, &self.top, head, change, old_path, &hunk)
            .map_err(failed)
    }

    fn undo_discard(&self, id: ActionId) -> Done {
        let mut row = self.find(id)?;
        let State::Discard { branch, .. } = &row.state else {
            return Err(Rejection::NotFound {});
        };
        self.idle()?;
        if self.scan()?.branch != *branch {
            return Err(changed(vec!["HEAD".into()]));
        }
        let kept = self.load(&row, "discard").map_err(failed)?;
        self.at(&mut row, Step::UndoDiscard)?;
        match changeset::put(&self.tools, &self.top, &kept, Side::Before) {
            Ok(()) => {
                crate::kill_point("git-put");
                self.discard_undone(row, count(kept.changes.len()))
            }
            Err(e) => self.settle(row, true, Err(put_failed(e))),
        }
    }

    fn discard_undone(&self, row: Row, files: u32) -> Done {
        self.forget(&row, "discard");
        let conflicts = Vec::new();
        self.settle(
            row,
            false,
            Ok(Created::Git(GitDone::PutBack { files, conflicts })),
        )
    }

    fn rebase(
        &self,
        project: &Project,
        found: &chasm_catalog::Worktree,
        onto: Option<&str>,
        seen: &SeenRebase,
    ) -> Done {
        let plan = landing::rebase_plan(&self.tools, project, found, onto)
            .map_err(|e| Rejection::WorktreeFailed(step_failure(WorktreeStage::Check, e)))?;
        let Some(branch) = plan.branch else {
            return Err(failed("HEAD is detached"));
        };
        let scan = self.scan()?;
        if plan.target != seen.onto {
            return Err(changed(vec![plan.onto]));
        }
        if scan.version != seen.version || scan.head.as_ref() != Some(&plan.before) {
            return Err(changed(vec!["the uncommitted changes".into()]));
        }
        let rebase = Rebase {
            branch: Some(branch),
            before: plan.before.clone(),
            onto: plan.onto,
            target: plan.target,
            after: None,
            aside: Aside::None {},
            update: None,
        };
        if plan.up_to_date {
            return Ok(self.rebased_as(&rebase, &plan.before, None));
        }
        let from = plan.from.as_deref();
        self.rebase_beside(rebase, &scan, |target| {
            rebasing::start(&self.tools, &self.top, target, from).map_err(|e| e.message)
        })
    }

    /// Has `git` rebase what is checked out onto the target of `rebase`
    /// with the uncommitted changes of `scan` set aside meanwhile.
    fn rebase_beside(
        &self,
        mut rebase: Rebase,
        scan: &Scan,
        git: impl FnOnce(&str) -> Result<(), String>,
    ) -> Done {
        rebasing::keeps_ignored(&self.tools, &self.top, &rebase.target)
            .map_err(|e| failed(e.message))?;
        let files = rebasing::to_set_aside(scan);
        let changes = changeset::to_head(&self.tools, &self.top, Some(&rebase.before), &files)
            .map_err(failed)?;
        if self.scan()?.version != scan.version {
            return Err(changed(vec!["the uncommitted changes".into()]));
        }
        if !files.is_empty() {
            rebase.aside = Aside::Kept {};
        }
        let mut row = self.row(State::Rebase(rebase));
        if !files.is_empty() {
            self.at(&mut row, Step::SetAside)?;
            let kept = changeset::keep(
                &self.tools,
                &self.top,
                &row.reference("aside"),
                changes,
                Some(&files),
                &[],
                now_ms(),
            );
            let put = match kept {
                Ok(kept) => {
                    crate::kill_point("git-kept");
                    changeset::put(&self.tools, &self.top, &kept, Side::After)
                }
                Err(e) => Err(e.into()),
            };
            match put {
                Ok(()) => crate::kill_point("git-put"),
                Err(e @ PutError::Unfinished(_)) => {
                    return self.settle(row, true, Err(put_failed(e)));
                }
                Err(e) => {
                    self.forget(&row, "aside");
                    return self.settle(row, false, Err(put_failed(e)));
                }
            }
        }
        if let Err(e) = self.at(&mut row, Step::Rebase) {
            // As the row says still: the changes go back.
            return self.set_aside_undone(row).and(Err(e));
        }
        let target = row.rebase().expect("a rebase's").target.clone();
        let failure = git(&target).err();
        crate::kill_point("git-rebased");
        self.rebased(row, failure)
    }

    /// Puts the own commits of `branch`, checked out as `scan` says, on top
    /// of commit `to` of its remote branch `from`, which has `commits` more.
    fn put_on_top(
        &self,
        branch: &str,
        scan: &Scan,
        from: String,
        to: String,
        commits: u64,
    ) -> Done {
        let rebase = Rebase {
            branch: Some(branch.to_owned()),
            before: scan.head.clone().unwrap_or_default(),
            onto: from,
            target: to,
            after: None,
            aside: Aside::None {},
            update: Some(commits),
        };
        self.rebase_beside(rebase, scan, |target| {
            let by = Instant::now() + on_top_limit();
            rebasing::put_on_top(&self.tools, &self.top, target, by).map_err(
                |e| match Instant::now() >= by {
                    true => "git took too long: a hook or the signing of commits may be \
                             waiting for an answer"
                        .into(),
                    false => e.message,
                },
            )
        })
    }

    /// Takes back the update of `row`, which stopped at `conflicts` or for
    /// `failure`.
    fn take_back(&self, mut row: Row, conflicts: Vec<String>, failure: String) -> Done {
        // An agent told to go on beside it may have written to the files,
        // which are kept until the row is pruned.
        self.forget(&row, "abort");
        let kept = changeset::keep_files(&self.tools, &self.top, &row.reference("abort"), now_ms());
        let aborted = kept.and_then(|()| rebasing::abort(&self.tools, &self.top));
        if let Err(e) = aborted {
            let top = self.top.display();
            let message = format!(
                "{failure}\nIts rebase is still in progress, as taking it back failed: {e}. Run \
                 `git rebase --abort` in {top}"
            );
            return self.settle(row, true, Err(failed(message)));
        }
        crate::kill_point("git-aborted");
        let set_aside = self.returned_exactly(&mut row);
        if matches!(set_aside, Some(Returned::Kept { .. })) {
            let message = format!("{failure}\nthe uncommitted changes are still set aside");
            return self.settle(row, true, Err(failed(message)));
        }
        let rebase = row.rebase().expect("a rebase's");
        let why = match conflicts.is_empty() {
            true => failed(failure),
            false => not_updated(UpdateRefused::Conflicts {
                branch: rebase.branch.clone().unwrap_or_default(),
                from: rebase.onto.clone(),
                files: conflicts,
            }),
        };
        self.settle(row, true, Err(why))
    }

    /// Puts back changes set aside for a rebase that never began. No
    /// receipt says so.
    fn set_aside_undone(&self, mut row: Row) -> Result<(), Rejection> {
        let left = (self.load(&row, "aside"))
            .map_err(PutError::AsWere)
            .and_then(|kept| changeset::put_rest(&self.tools, &self.top, &kept, Side::Before));
        let back = matches!(&left, Ok(left) if left.is_empty());
        if back {
            self.forget(&row, "aside");
        }
        row.running = None;
        (self.settle_row(&row, !back, None)).map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })
    }

    /// The commits of the branch's own that `head` has beyond `rebase`'s
    /// target, if git can count them.
    fn own_commits(&self, rebase: &Rebase, head: &str) -> Option<u64> {
        let by = Instant::now() + Duration::from_secs(60);
        let (tools, top) = (&self.tools, &self.top);
        let theirs = chasm_catalog::upstream::not_own(tools, top, &rebase.onto, by).ok()?;
        landing::commits_beyond(tools, top, &rebase.target, head, &theirs)
    }

    fn rebased_as(&self, rebase: &Rebase, head: &str, set_aside: Option<Returned>) -> Created {
        if let Some(commits) = rebase.update {
            let kept = set_aside.filter(|r| matches!(r, Returned::Kept { .. }));
            return Created::Git(GitDone::Updated {
                branch: rebase.branch.clone().unwrap_or_default(),
                from: rebase.onto.clone(),
                commits,
                own: self.own_commits(rebase, head).unwrap_or(0),
                set_aside: kept.map(Box::new),
            });
        }
        Created::Rebased {
            branch: rebase.branch.clone().unwrap_or_default(),
            onto: rebase.onto.clone(),
            moved: rebase.before != head,
            commits: self.own_commits(rebase, head),
            set_aside: set_aside.map(Box::new),
        }
    }

    /// Goes on from where git left the rebase of `row`: stopped, done or
    /// not begun, whatever `failure` it told.
    fn rebased(&self, mut row: Row, failure: Option<String>) -> Done {
        let looked = (|| {
            let under_way = rebasing::under_way(&self.tools, &self.top)?.is_some();
            Ok((under_way, changeset::scan(&self.tools, &self.top)?))
        })();
        let (under_way, scan) = match looked {
            Ok(looked) => looked,
            Err(e) => {
                let e: chasm_worktree::GitError = e;
                return self.settle(row, true, Err(failed(e.message)));
            }
        };
        let failure = failure.unwrap_or_else(|| "the rebase was cut short".into());
        let rebase = row.rebase_mut();
        if under_way {
            let conflicts = unmerged(&scan);
            if rebase.update.is_some() {
                return self.take_back(row, conflicts, failure);
            }
            let result = match conflicts.is_empty() {
                true => failed(format!("{failure}\nthe rebase is still in progress")),
                false => Rejection::RebaseStopped {
                    onto: rebase.onto.clone(),
                    conflicts,
                    set_aside: rebase.aside == Aside::Kept {},
                },
            };
            return self.settle(row, true, Err(result));
        }
        let here = scan.branch == rebase.branch;
        let by = Instant::now() + Duration::from_secs(60);
        let head = scan.head.unwrap_or_default();
        let onto = merge::is_ancestor(&self.tools, &self.top, &rebase.target, &head, by);
        if here && onto == Some(true) {
            rebase.after = Some(head.clone());
            if let (Some(_), Some(branch)) = (rebase.update, &rebase.branch)
                && let Err(e) = rebasing::record_rewritten(
                    &self.tools,
                    &self.top,
                    branch,
                    &rebase.before,
                    &head,
                    by,
                )
            {
                eprintln!("chasmd: cannot record which commits of {branch} were rewritten: {e}");
            }
            let set_aside = match rebase.aside {
                Aside::Kept {} => {
                    if let Err(e) = self.at(&mut row, Step::PutBackLast) {
                        return self.settle(row, true, Err(e));
                    }
                    crate::kill_point("git-putting-back");
                    Some(match self.put_back(&mut row, false) {
                        Ok((files, _)) => Returned::Back { files },
                        Err(kept) => kept,
                    })
                }
                _ => None,
            };
            let created = self.rebased_as(row.rebase().expect("a rebase's"), &head, set_aside);
            return self.settle(row, true, Ok(created));
        }
        if !here || head != rebase.before {
            // Someone moved on from it: the changes wait to be put back.
            return self.settle(row, true, Err(failed(failure)));
        }
        match self.returned_exactly(&mut row) {
            None | Some(Returned::Back { .. }) => self.settle(row, false, Err(failed(failure))),
            Some(Returned::Kept { .. }) => {
                let message = format!("{failure}\nthe uncommitted changes are still set aside");
                self.settle(row, true, Err(failed(message)))
            }
        }
    }

    /// Puts the changes set aside back where they were, on the commit they
    /// were made on; none if there are none.
    fn returned_exactly(&self, row: &mut Row) -> Option<Returned> {
        if row.rebase()?.aside == (Aside::None {}) {
            return None;
        }
        let kept = match self.load(row, "aside") {
            Ok(kept) => kept,
            Err(message) => {
                return Some(Returned::Kept {
                    conflicts: Vec::new(),
                    message: Some(message),
                });
            }
        };
        let (left, message) = match changeset::put_rest(&self.tools, &self.top, &kept, Side::Before)
        {
            Ok(left) if left.is_empty() => {
                self.forget(row, "back");
                self.forget(row, "aside");
                row.rebase_mut().aside = Aside::None {};
                return Some(Returned::Back {
                    files: count(kept.changes.len()),
                });
            }
            Ok(left) => (left, None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        self.forget(row, "back");
        row.rebase_mut().aside = Aside::Kept {};
        Some(Returned::Kept {
            conflicts: left,
            message,
        })
    }

    /// Puts the changes set aside back on HEAD; how many files, and those
    /// in conflict, which need `markers`.
    fn put_back(&self, row: &mut Row, markers: bool) -> Result<(u32, Vec<String>), Returned> {
        let kept = |message: String| Returned::Kept {
            conflicts: Vec::new(),
            message: Some(message),
        };
        let back = row.reference("back");
        let before = row.rebase().expect("a rebase's").before.clone();
        // Its last try was cut short: that one is finished.
        if let Some(kept_back) =
            changeset::load(&self.tools, &self.top, &back).map_err(|e| kept(e.message))?
        {
            changeset::put_rest(&self.tools, &self.top, &kept_back, Side::After)
                .map_err(|e| kept(e.to_string()))?;
            row.rebase_mut().aside = Aside::Back {};
            // The try didn't say which files it wrote with markers.
            let conflicts = (|| {
                let aside = self.load(row, "aside").ok()?;
                let head = changeset::scan(&self.tools, &self.top).ok()?.head?;
                let again =
                    rebasing::put_back(&self.tools, &self.top, &aside, &before, &head, true);
                match again.ok()? {
                    rebasing::Back::Ready { conflicts, .. } => Some(conflicts),
                    rebasing::Back::Conflicts(_) => None,
                }
            })();
            return Ok((
                count(kept_back.changes.len()),
                conflicts.unwrap_or_default(),
            ));
        }
        let aside = self.load(row, "aside").map_err(kept)?;
        let scan = changeset::scan(&self.tools, &self.top).map_err(|e| kept(e.message))?;
        let head = scan.head.clone().unwrap_or_default();
        // On the commit they were made on they come back exactly, those an
        // undo cut short put back already among them. Where someone changed
        // one since, nothing is written, and it is told below.
        if head == before {
            match changeset::put(&self.tools, &self.top, &aside, Side::Before) {
                Ok(()) => {
                    row.rebase_mut().aside = Aside::None {};
                    return Ok((count(aside.changes.len()), Vec::new()));
                }
                Err(PutError::Moved(_)) => {}
                Err(e) => return Err(kept(e.to_string())),
            }
        }
        let ready = rebasing::put_back(&self.tools, &self.top, &aside, &before, &head, markers)
            .map_err(|e| kept(e.message))?;
        let (changes, conflicts) = match ready {
            rebasing::Back::Ready { changes, conflicts } => (changes, conflicts),
            rebasing::Back::Conflicts(conflicts) => {
                return Err(Returned::Kept {
                    conflicts,
                    message: None,
                });
            }
        };
        let theirs: Vec<&str> = (changes.iter())
            .map(|c| c.path.as_str())
            .filter(|path| scan.file(path).is_some())
            .collect();
        if !theirs.is_empty() {
            return Err(kept(format!("{} has other changes now", theirs.join(", "))));
        }
        let put = changeset::keep(&self.tools, &self.top, &back, changes, None, &[], now_ms())
            .map_err(PutError::from)
            .and_then(|kept| {
                crate::kill_point("git-back-kept");
                changeset::put(&self.tools, &self.top, &kept, Side::After)
            });
        if let Err(e) = put {
            if !matches!(e, PutError::Unfinished(_)) {
                self.forget(row, "back");
            }
            return Err(kept(e.to_string()));
        }
        crate::kill_point("git-back-put");
        row.rebase_mut().aside = Aside::Back {};
        Ok((count(aside.changes.len()), conflicts))
    }

    /// [`GitAct::PutBack`].
    fn put_back_asked(&self, id: ActionId, markers: bool) -> Done {
        let mut row = self.find(id)?;
        let Some(rebase) = row.rebase().filter(|r| r.aside == Aside::Kept {}) else {
            return Err(Rejection::NotFound {});
        };
        self.idle()?;
        let branch = self.scan()?.branch;
        if branch != rebase.branch {
            let on = rebase.branch.as_deref().unwrap_or("a detached HEAD");
            return Err(failed(format!(
                "the changes were made on {on}; check it out first"
            )));
        }
        self.at(&mut row, Step::PutBack)?;
        crate::kill_point("git-putting-back");
        self.put_back_done(row, markers)
    }

    fn put_back_done(&self, mut row: Row, markers: bool) -> Done {
        let done = match self.put_back(&mut row, markers) {
            Ok((files, conflicts)) => Ok(Created::Git(GitDone::PutBack { files, conflicts })),
            Err(Returned::Kept {
                message: Some(message),
                ..
            }) => Err(failed(message)),
            Err(Returned::Kept { conflicts, .. }) => {
                Err(Rejection::Git(GitRefused::Conflicts { files: conflicts }))
            }
            Err(Returned::Back { .. }) => unreachable!("not an error"),
        };
        self.settle(row, true, done)
    }

    /// The row of the rebase stopped here, a new one if chasmd didn't start
    /// it, once the worktree is known to be as `version` says.
    fn stopped(&self, version: &str) -> Result<(Row, Scan), Rejection> {
        let under_way = rebasing::under_way(&self.tools, &self.top)
            .map_err(|e| failed(e.message))?
            .ok_or_else(|| failed("no rebase is in progress"))?;
        let scan = self.scan()?;
        if scan.version != version {
            return Err(changed(vec!["the worktree".into()]));
        }
        let history::Rebase {
            branch,
            onto: Some(target),
            before: Some(before),
            ..
        } = under_way
        else {
            return Err(failed("git doesn't say where the rebase started"));
        };
        let top = self.top.to_string_lossy();
        let rows = (self.shared)
            .with_db(|db| select(db, "top = ?1 AND kind = 'rebase'", [top]))
            .map_err(|e| Rejection::Internal {
                message: e.to_string(),
            })?;
        let known = rows.into_iter().find(|row| {
            row.rebase().is_some_and(|r| {
                r.after.is_none()
                    && r.update.is_none()
                    && (&r.branch, &r.before, &r.target) == (&branch, &before, &target)
            })
        });
        let row = known.unwrap_or_else(|| {
            self.row(State::Rebase(Rebase {
                branch,
                before,
                onto: target.chars().take(10).collect(),
                target,
                after: None,
                aside: Aside::None {},
                update: None,
            }))
        });
        Ok((row, scan))
    }

    fn go_on(&self, version: &str) -> Done {
        let (mut row, scan) = self.stopped(version)?;
        let files =
            rebasing::unresolved(&self.tools, &self.top, &scan).map_err(|e| failed(e.message))?;
        if !files.is_empty() {
            return Err(Rejection::Git(GitRefused::Conflicts { files }));
        }
        self.at(&mut row, Step::Rebase)?;
        crate::kill_point("git-begun");
        let failure = rebasing::go_on(&self.tools, &self.top, &scan).err();
        crate::kill_point("git-rebased");
        self.rebased(row, failure.map(|e| e.message))
    }

    fn abort(&self, version: &str) -> Done {
        let (mut row, _) = self.stopped(version)?;
        let before = row.rebase().expect("a rebase's").before.clone();
        rebasing::keeps_ignored(&self.tools, &self.top, &before).map_err(|e| failed(e.message))?;
        self.at(&mut row, Step::Abort)?;
        // Of an abort that failed.
        self.forget(&row, "abort");
        let reference = row.reference("abort");
        let kept = changeset::keep_files(&self.tools, &self.top, &reference, now_ms());
        if let Err(e) = kept {
            return self.settle(row, true, Err(failed(e.message)));
        }
        crate::kill_point("git-kept");
        // Kept as it was seen.
        match self.scan() {
            Ok(scan) if scan.version == version => {}
            Ok(_) => {
                return self.settle(row, true, Err(changed(vec!["the worktree".into()])));
            }
            Err(e) => return self.settle(row, true, Err(e)),
        }
        if let Err(e) = rebasing::abort(&self.tools, &self.top) {
            return self.settle(row, true, Err(failed(e.message)));
        }
        crate::kill_point("git-aborted");
        self.aborted(row)
    }

    fn aborted(&self, mut row: Row) -> Done {
        let set_aside = self.returned_exactly(&mut row);
        let done = GitDone::RebaseAborted {
            branch: row.rebase().and_then(|r| r.branch.clone()),
            set_aside: set_aside.map(Box::new),
            kept: row.reference("abort"),
        };
        self.settle(row, true, Ok(Created::Git(done)))
    }

    fn undo_rebase(&self, id: ActionId) -> Done {
        let mut row = self.find(id)?;
        let Some(rebase) = row.rebase() else {
            return Err(Rejection::NotFound {});
        };
        let Some(after) = &rebase.after else {
            return Err(Rejection::NotFound {});
        };
        self.idle()?;
        let scan = self.scan()?;
        if scan.head.as_ref() != Some(after) || scan.branch != rebase.branch {
            return Err(changed(vec!["HEAD".into()]));
        }
        let left = match rebase.aside {
            Aside::Back {} => self.load(&row, "back").map_err(failed)?.changes,
            _ => Vec::new(),
        };
        let moved = changeset::differs(&self.tools, &self.top, &scan, &left)
            .map_err(|e| failed(e.message))?;
        if !moved.is_empty() {
            return Err(changed(moved));
        }
        rebasing::keeps_ignored(&self.tools, &self.top, &rebase.before)
            .map_err(|e| failed(e.message))?;
        self.at(&mut row, Step::UndoRebase)?;
        crate::kill_point("git-begun");
        self.unrebased(row)
    }

    /// Undoes the rebase of `row` from wherever it is: HEAD says whether the
    /// branch went back yet.
    fn unrebased(&self, mut row: Row) -> Done {
        let head = match changeset::scan(&self.tools, &self.top) {
            Ok(scan) if row.rebase().is_some_and(|r| r.branch == scan.branch) => scan.head,
            Ok(_) => return self.settle(row, true, Err(changed(vec!["HEAD".into()]))),
            Err(e) => return self.settle(row, true, Err(failed(e.message))),
        };
        let rebase = row.rebase().expect("a rebase's").clone();
        if head == rebase.after {
            let back = match rebase.aside {
                Aside::Back {} => match self.load(&row, "back") {
                    Ok(back) => Some(back),
                    Err(e) => return self.settle(row, true, Err(failed(e))),
                },
                _ => None,
            };
            let out = match &back {
                Some(back) => changeset::put_rest(&self.tools, &self.top, back, Side::Before),
                None => Ok(Vec::new()),
            };
            crate::kill_point("git-out");
            let moved = match out {
                Ok(left) if left.is_empty() => {
                    rebasing::move_to(&self.tools, &self.top, &rebase.before)
                        .map_err(|e| failed(e.message))
                }
                Ok(left) => Err(changed(left)),
                Err(e) => Err(put_failed(e)),
            };
            if let Err(mut e) = moved {
                // Back on the rebased commits.
                if let Some(back) = &back
                    && let Err(again) =
                        changeset::put_rest(&self.tools, &self.top, back, Side::After)
                {
                    row.rebase_mut().aside = Aside::Kept {};
                    e = failed(format!("{again}; the uncommitted changes are set aside"));
                }
                return self.settle(row, true, Err(e));
            }
            crate::kill_point("git-moved");
        } else if head.as_ref() != Some(&rebase.before) {
            return self.settle(row, true, Err(changed(vec!["HEAD".into()])));
        }
        let returned = self.returned_exactly(&mut row);
        row.rebase_mut().after = None;
        let set_aside = returned.filter(|r| matches!(r, Returned::Kept { .. }));
        let keep = set_aside.is_some();
        let done = GitDone::RebaseUndone {
            branch: rebase.branch.unwrap_or_default(),
            set_aside: set_aside.map(Box::new),
        };
        self.settle(row, keep, Ok(Created::Git(done)))
    }

    fn create_branch(&self, name: &str, head: &str) -> Done {
        self.idle()?;
        let scan = self.scan()?;
        let there = scan.head.as_deref() == Some(head);
        let done = || {
            Ok(Created::Git(GitDone::BranchCreated {
                name: name.to_owned(),
            }))
        };
        // This request again, after a crash took its answer.
        if there && scan.branch.as_deref() == Some(name) {
            return done();
        }
        if !there || scan.branch.is_some() {
            return Err(changed(vec!["HEAD".into()]));
        }
        publish::create_branch(&self.tools, &self.top, name, head).map_err(failed)?;
        crate::kill_point("git-branched");
        done()
    }

    /// Finishes `row`, which a chasmd that ended was at `step` of.
    fn finish(&self, row: Row, step: Step) -> Result<(), String> {
        let done = match step {
            Step::Discard | Step::UndoDiscard => {
                let undo = step == Step::UndoDiscard;
                // The copy is made before a discard and goes after an undo.
                if !self.kept(&row, "discard")? {
                    if undo {
                        let State::Discard { files, .. } = row.state else {
                            return Err("not a discard's row".into());
                        };
                        let _ = self.discard_undone(row, files);
                        return Ok(());
                    }
                    let gone = self.settle_row(&row, false, None);
                    return gone.map_err(|e| e.to_string());
                }
                let kept = self.load(&row, "discard")?;
                let side = if undo { Side::Before } else { Side::After };
                match changeset::put_rest(&self.tools, &self.top, &kept, side) {
                    Ok(left) if undo && left.is_empty() => {
                        self.discard_undone(row, count(kept.changes.len()))
                    }
                    Ok(left) if undo => self.settle(row, true, Err(changed(left))),
                    Ok(left) => {
                        let files = count(kept.changes.len() - left.len());
                        self.settle(row, true, Ok(Created::Git(GitDone::Discarded { files })))
                    }
                    Err(e) => self.settle(row, true, Err(put_failed(e))),
                }
            }
            Step::SetAside => {
                if self.kept(&row, "aside")? {
                    return self.set_aside_undone(row).map_err(|e| format!("{e:?}"));
                }
                let gone = self.settle_row(&row, false, None);
                return gone.map_err(|e| e.to_string());
            }
            Step::Rebase | Step::PutBackLast => self.rebased(row, None),
            Step::PutBack => self.put_back_done(row, false),
            Step::Abort => {
                if rebasing::under_way(&self.tools, &self.top)?.is_some() {
                    let mut row = row;
                    row.running = None;
                    let as_was = self.settle_row(&row, true, None);
                    return as_was.map_err(|e| e.to_string());
                }
                self.aborted(row)
            }
            Step::UndoRebase => self.unrebased(row),
        };
        if let Err(e) = done {
            eprintln!("chasmd: finished {} cut short: {e:?}", self.action);
        }
        Ok(())
    }
}

fn unmerged(scan: &Scan) -> Vec<String> {
    (scan.files.iter())
        .filter(|f| f.kind == Kind::Unmerged)
        .map(|f| f.path.clone())
        .collect()
}

/// The files of `scan` that `what` names, if they are as it saw them.
fn picked<'a>(scan: &'a Scan, what: &Discard) -> Result<Vec<&'a Dirty>, Rejection> {
    let seen = match what {
        Discard::All { version } if *version == scan.version => {
            return Ok(scan.files.iter().collect());
        }
        Discard::All { .. } => {
            return Err(changed(vec!["the uncommitted changes".into()]));
        }
        Discard::Files { files } => files.as_slice(),
        Discard::Hunk { file, .. } => std::slice::from_ref(file),
    };
    let mut files: Vec<&Dirty> = Vec::new();
    let mut moved = Vec::new();
    for SeenFile { path, version } in seen {
        match scan.file(path).filter(|f| f.version == *version) {
            Some(file) if files.contains(&file) => {}
            Some(file) => files.push(file),
            None => moved.push(path.clone()),
        }
    }
    match moved.is_empty() {
        true => Ok(files),
        false => Err(changed(moved)),
    }
}

/// Runs `write` on `worktree`, held, once no agent but `from` works there.
fn holding(
    shared: &Arc<Shared>,
    id: ActionId,
    action: &Action,
    worktree: &WorktreeRef,
    from: Option<SessionId>,
    write: impl FnOnce(&Work<'_>, &Catalog, &chasm_catalog::Worktree) -> Done,
) -> Result<Option<Created>, Rejection> {
    holding_under(shared, id, action, worktree, from, false, write)
}

/// [`holding`], with `busy` whoever works there.
fn holding_under(
    shared: &Arc<Shared>,
    id: ActionId,
    action: &Action,
    worktree: &WorktreeRef,
    from: Option<SessionId>,
    busy: bool,
    write: impl FnOnce(&Work<'_>, &Catalog, &chasm_catalog::Worktree) -> Done,
) -> Result<Option<Created>, Rejection> {
    let path = Path::new(&worktree.path);
    let mut hold = Hold::new(shared, id);
    hold.add(path, CheckoutRole::Source)?;
    if !busy && let Some(at_work) = agent_at_work_or_starting(shared, path, from).map_err(failed)? {
        return Err(reason(busy_with(path, at_work, None)));
    }
    let (catalog, found, tools) = located(shared, worktree).map_err(reason)?;
    let work = Work {
        shared,
        tools,
        top: chasm_core::os::canonicalize(path).map_err(|e| failed(e.to_string()))?,
        git_dir: catalog.project.git_dir.clone(),
        action: id,
        hash: command::hash(action),
    };
    // What a write that panicked left; this may be that action again.
    let left = finish_left(shared, Some(&work.top));
    let known = shared.with_db(|db| command::receipt(db, id, &work.hash));
    if left > 0 && !matches!(known, Ok(None)) {
        return Err(Rejection::InProgress {});
    }
    let done = write(&work, &catalog, &found);
    refresh(shared, &catalog.project.root);
    done.map(Some)
}

/// [`command::act_detached`] for `Action::Git`.
pub(crate) fn act(
    shared: &Arc<Shared>,
    id: ActionId,
    action: &Action,
) -> Result<Option<Created>, Rejection> {
    let Action::Git { worktree, act } = action else {
        unreachable!("routed by its kind")
    };
    if let GitAct::Push {
        branch,
        head,
        to,
        replace,
    } = act
    {
        return push(shared, worktree, branch, head, to, *replace).map(Some);
    }
    if let GitAct::Update { branch, busy } = act {
        return update(shared, id, action, worktree, branch, *busy);
    }
    // An agent may go on with the rebase whose conflicts it resolved.
    let from = match act {
        GitAct::ContinueRebase { from, .. } => *from,
        _ => None,
    };
    holding(shared, id, action, worktree, from, |w, _, _| match act {
        GitAct::Discard { head, branch, what } => {
            w.discard(head.as_deref(), branch.as_deref(), what)
        }
        GitAct::UndoDiscard { discard } => w.undo_discard(*discard),
        GitAct::UndoRebase { rebase } => w.undo_rebase(*rebase),
        GitAct::PutBack { rebase, conflicts } => w.put_back_asked(*rebase, *conflicts),
        GitAct::ContinueRebase { version, .. } => w.go_on(version),
        GitAct::AbortRebase { version } => w.abort(version),
        GitAct::CreateBranch { name, head } => w.create_branch(name, head),
        GitAct::Push { .. } | GitAct::Update { .. } => unreachable!("done above"),
    })
}

/// [`command::act_detached`] for a `RebaseWorktree` that sets changes
/// aside.
pub(crate) fn rebase(
    shared: &Arc<Shared>,
    id: ActionId,
    action: &Action,
) -> Result<Option<Created>, Rejection> {
    let Action::RebaseWorktree {
        worktree,
        onto,
        from,
        set_aside: Some(seen),
    } = action
    else {
        unreachable!("routed by its kind")
    };
    holding(shared, id, action, worktree, *from, |w, catalog, found| {
        w.rebase(&catalog.project, found, onto.as_deref(), seen)
    })
}

/// What an update of a branch would do.
enum Ahead {
    /// It has every commit of the remote's `from`.
    None { from: String },
    /// It gets `commits` more, up to `to`, below the `own` ones it has.
    By {
        from: String,
        to: String,
        commits: u64,
        own: u64,
    },
}

fn not_updated(why: UpdateRefused) -> Rejection {
    Rejection::Git(GitRefused::Update(why))
}

/// How `branch`, checked out in `dir`, stands to its remote branch as last
/// fetched.
fn ahead(tools: &Tools, dir: &Path, branch: &str) -> Result<Ahead, Rejection> {
    let by = Instant::now() + COUNT;
    let up = chasm_catalog::upstream::upstream(tools, dir, branch, by).map_err(failed)?;
    let up = up.ok_or_else(|| {
        not_updated(UpdateRefused::Untracked {
            branch: branch.to_owned(),
        })
    })?;
    let from = up.of.name();
    match (up.behind, up.ahead) {
        (0, _) => Ok(Ahead::None { from }),
        (commits, own) => {
            let to = chasm_catalog::upstream::tip(tools, dir, &up.of, by).map_err(failed)?;
            Ok(Ahead::By {
                from,
                to,
                commits,
                own,
            })
        }
    }
}

/// [`GitAct::Update`]. The remote is asked before the worktree is held, so
/// that merges into it don't wait for a network.
fn update(
    shared: &Arc<Shared>,
    id: ActionId,
    action: &Action,
    worktree: &WorktreeRef,
    branch: &str,
    busy: bool,
) -> Result<Option<Created>, Rejection> {
    let (catalog, found, tools) = located(shared, worktree).map_err(reason)?;
    let dir = &found.path;
    if found.branch_name() != Some(branch) {
        return Err(changed(vec!["HEAD".into()]));
    }
    let by = Instant::now() + COUNT;
    let up = chasm_catalog::upstream::upstream(&tools, dir, branch, by).map_err(failed)?;
    let Some(of) = up.map(|up| up.of) else {
        return Err(not_updated(UpdateRefused::Untracked {
            branch: branch.to_owned(),
        }));
    };
    let mut ctx = StepCtx {
        tools: &tools,
        timeout: fetch::FOR_USER.limit,
        stop: &AtomicBool::new(false),
        on_line: &mut |_| {},
        on_progress: &mut |_| {},
        on_spawn: &mut |_| {},
    };
    let git_dir = &catalog.project.git_dir;
    fetch::refresh(git_dir, dir, &of, fetch::FOR_USER, &mut ctx).map_err(|e| {
        let (from, message) = (of.name(), e.message);
        not_updated(match e.kind {
            FailKind::TimedOut => UpdateRefused::Unreachable {
                from,
                message: "the remote didn't answer in time".into(),
            },
            _ if publish::wants_sign_in(&message) => UpdateRefused::SignIn { from, message },
            _ => UpdateRefused::Unreachable { from, message },
        })
    })?;
    shared.upstreams(crate::publish::upstream::UpstreamMsg::Fetched(
        worktree.project.clone(),
    ));
    let updated = |from, commits| {
        Created::Git(GitDone::Updated {
            branch: branch.to_owned(),
            from,
            commits,
            own: 0,
            set_aside: None,
        })
    };
    // An agent at work is no matter if nothing moves.
    if let Ahead::None { from } = ahead(&tools, dir, branch)? {
        return Ok(Some(updated(from, 0)));
    }
    holding_under(shared, id, action, worktree, None, busy, |w, _, _| {
        w.idle()?;
        let scan = w.scan()?;
        let (Some(head), Some(on)) = (&scan.head, scan.branch.as_deref()) else {
            return Err(changed(vec!["HEAD".into()]));
        };
        if on != branch {
            return Err(changed(vec!["HEAD".into()]));
        }
        let (from, to, commits, own) = match ahead(&w.tools, &w.top, branch)? {
            Ahead::None { from } => return Ok(updated(from, 0)),
            Ahead::By {
                from,
                to,
                commits,
                own,
            } => (from, to, commits, own),
        };
        let by = Some(Instant::now() + COUNT);
        let since = history::fork(&w.tools, &w.top, head, &[&to], by)
            .map_err(|e| failed(e.message))?
            .ok_or_else(|| failed(format!("{branch} and {from} have no commit in common")))?;
        let moves = landing::changed_paths(&w.tools, &w.top, &since, &to).map_err(failed)?;
        let files: Vec<String> = (scan.files.iter())
            .filter(|f| moves.contains(&f.path))
            .map(|f| f.path.clone())
            .collect();
        if !files.is_empty() {
            return Err(not_updated(UpdateRefused::Uncommitted { from, files }));
        }
        if own > 0 {
            return w.put_on_top(branch, &scan, from, to, commits);
        }
        landing::fast_forward(&w.tools, &w.top, &to).map_err(failed)?;
        crate::kill_point("git-updated");
        Ok(updated(from, commits))
    })
}

fn push(
    shared: &Shared,
    worktree: &WorktreeRef,
    branch: &str,
    head: &str,
    to: &SeenRemote,
    replace: bool,
) -> Done {
    let (catalog, found, tools) = located(shared, worktree).map_err(reason)?;
    let dir = &found.path;
    let scan = changeset::scan(&tools, dir).map_err(|e| failed(e.message))?;
    if scan.branch.as_deref() != Some(branch) || scan.head.as_deref() != Some(head) {
        return Err(changed(vec!["HEAD".into()]));
    }
    let base = landing::base(&tools, &catalog.project, &found);
    let known = publish::pushed_to(&tools, dir, branch, base.as_ref().map(|b| b.branch()), head)
        .map_err(|e| failed(e.message))?;
    let agrees = match &known {
        Some(known) => (&known.remote, &known.branch) == (&to.remote, &to.branch),
        None => to.branch == branch && to.commit.is_none(),
    };
    if !agrees {
        return Err(changed(vec![format!("{}/{}", to.remote, to.branch)]));
    }
    if !publish::is_remote(&tools, dir, &to.remote).map_err(|e| failed(e.message))? {
        return Err(failed(format!("there is no remote {}", to.remote)));
    }
    let request = publish::Push {
        branch,
        head,
        remote: &to.remote,
        to: &to.branch,
        at: to.commit.as_deref(),
        replace,
    };
    let pushed = publish::push(&tools, dir, &request, Instant::now() + PUSH_TIMEOUT);
    crate::kill_point("git-pushed");
    refresh(shared, &catalog.project.root);
    let refused = |why| Rejection::Git(GitRefused::Push(why));
    match pushed {
        Ok(upstream) => Ok(Created::Git(GitDone::Pushed {
            remote: to.remote.clone(),
            branch: to.branch.clone(),
            upstream,
        })),
        Err(publish::PushError::Replaces) => Err(refused(PushRefused::Replaces {})),
        Err(publish::PushError::Moved(commit)) => Err(refused(PushRefused::Moved { commit })),
        Err(publish::PushError::SignIn(message)) => Err(refused(PushRefused::SignIn { message })),
        Err(publish::PushError::Refused(message)) => {
            Err(refused(PushRefused::Rejected { message }))
        }
        Err(publish::PushError::Failed(message)) => Err(failed(message)),
    }
}

/// Finishes the writes a previous chasmd was at, before this one takes any
/// action.
pub(crate) fn recover(shared: &Shared) {
    finish_left(shared, None);
}

/// Finishes the writes cut short in the worktree at `top`, or in all;
/// how many there were.
fn finish_left(shared: &Shared, top: Option<&Path>) -> usize {
    let rows = shared.with_db(|db| select(db, "running IS NOT NULL", []));
    let rows = rows.unwrap_or_else(|e| {
        eprintln!("chasmd: cannot read the git writes cut short: {e}");
        Vec::new()
    });
    let mut n = 0;
    for row in rows {
        let Some(running) = row.running.clone() else {
            continue;
        };
        if top.is_some_and(|top| top != row.top) {
            continue;
        }
        n += 1;
        // Its copies stay for a worktree that comes back.
        if !row.top.exists() {
            continue;
        }
        let id = row.id;
        let finished = tools(shared).and_then(|tools| {
            Work {
                shared,
                tools,
                top: row.top.clone(),
                git_dir: row.git_dir.clone(),
                action: running.action,
                hash: running.hash,
            }
            .finish(row, running.step)
        });
        if let Err(e) = finished {
            eprintln!("chasmd: cannot finish the git write {id}, cut short: {e}");
        }
    }
    n
}

/// The changes the rebases of `rows` set aside in the worktree at `top` and
/// never put back.
fn still_aside(tools: &Tools, top: &Path, rows: &[Row]) -> Result<Vec<SetAside>, String> {
    let mut out = Vec::new();
    for row in rows {
        let Some(rebase) = row.rebase().filter(|r| r.aside == Aside::Kept {}) else {
            continue;
        };
        let kept = changeset::load(tools, top, &row.reference("aside")).map_err(|e| e.message)?;
        out.push(SetAside {
            rebase: row.id,
            branch: rebase.branch.clone().unwrap_or_default(),
            files: (kept.into_iter())
                .flat_map(|k| k.changes)
                .map(|c| c.path)
                .collect(),
        });
    }
    Ok(out)
}

/// The files of the worktree at `path` with changes a rebase set aside and
/// never put back.
pub(crate) fn files_set_aside(
    shared: &Shared,
    tools: &Tools,
    path: &Path,
) -> Result<Vec<String>, String> {
    // A checkout that is gone is still known by where it was.
    let top = chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let rows = shared
        .with_db(|db| select(db, "top = ?1", [top.to_string_lossy()]))
        .map_err(|e| e.to_string())?;
    let mut files: Vec<String> = still_aside(tools, &top, &rows)?
        .into_iter()
        .flat_map(|aside| aside.files)
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// Answers `GitState`.
pub(crate) fn state(shared: &Shared, worktree: &WorktreeRef) -> Result<FetchBody, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    // Taken before anything is read: a change from here on moves it.
    let moved = chasm_core::os::canonicalize(Path::new(&worktree.path))
        .ok()
        .and_then(|top| {
            let tools = tools(shared).ok()?;
            shared.watches.stamp(&tools, &top).ok()
        });
    let (catalog, found, tools) = located(shared, worktree).map_err(|e| match reason(e) {
        Rejection::NotFound {} => FetchError::NotFound {},
        Rejection::WorktreeFailed(failure) => internal(failure.message),
        other => internal(format!("{other:?}")),
    })?;
    let top = chasm_core::os::canonicalize(&found.path).map_err(|e| internal(e.to_string()))?;
    // Read before the files: a write that ends meanwhile moves these.
    let rows = shared
        .with_db(|db| select(db, "top = ?1 AND running IS NULL", [top.to_string_lossy()]))
        .map_err(|e| internal(e.to_string()))?;
    let scan = changeset::scan(&tools, &top).map_err(|e| internal(e.message))?;
    let discard = (rows.iter())
        .find(|r| matches!(&r.state, State::Discard { branch, .. } if *branch == scan.branch))
        .map(|r| r.id);
    let rebase = (rows.iter())
        .find(|r| {
            (r.rebase()).is_some_and(|r| {
                r.after.is_some() && r.after == scan.head && r.branch == scan.branch
            })
        })
        .map(|r| r.id);
    let set_aside = still_aside(&tools, &top, &rows).map_err(internal)?;
    let first_remote = match (&scan.branch, &scan.head) {
        (Some(branch), Some(head)) => {
            let base = landing::base(&tools, &catalog.project, &found);
            let known = publish::pushed_to(
                &tools,
                &top,
                branch,
                base.as_ref().map(|b| b.branch()),
                head,
            )
            .map_err(|e| internal(e.message))?;
            match known {
                Some(_) => None,
                None => {
                    publish::first_remote(&tools, &top, branch).map_err(|e| internal(e.message))?
                }
            }
        }
        _ => None,
    };
    let omitted = count(scan.files.len().saturating_sub(MAX_CHANGED_FILES));
    let state = GitState {
        head: scan.head,
        branch: scan.branch,
        version: scan.version,
        files: (scan.files.into_iter())
            .take(MAX_CHANGED_FILES)
            .map(|f| SeenFile {
                path: f.path,
                version: f.version,
            })
            .collect(),
        omitted,
        set_aside,
        discard,
        rebase,
        first_remote,
    };
    Ok(FetchBody::GitState {
        state: Box::new(state),
        moved,
    })
}

/// Deletes copies nothing can need: older than [`KEEP_MS`] at `now`, but
/// not of changes that never went back. How many rows went.
pub(crate) fn prune(shared: &Shared, now: i64) -> Result<u64, String> {
    let before = ActionId(ulid::Ulid::from_parts((now - KEEP_MS).max(0) as u64, 0));
    let rows = shared
        .with_db(|db| {
            select(
                db,
                "running IS NULL AND created_at < ?1 AND action_id < ?2",
                params![now - KEEP_MS, before.to_string()],
            )
        })
        .map_err(|e| e.to_string())?;
    let tools = tools(shared)?;
    let mut n = 0;
    for row in rows {
        if row.rebase().is_some_and(|r| r.aside == Aside::Kept {}) {
            continue;
        }
        // From the worktree for its submodules' copies, if it is there.
        let dir = if row.top.exists() {
            &row.top
        } else {
            &row.git_dir
        };
        if dir.exists() {
            for what in ["discard", "aside", "back", "abort"] {
                changeset::forget(&tools, dir, &row.reference(what))?;
            }
        }
        let gone = shared.with_db(|db| {
            db.execute(
                "DELETE FROM git_ops WHERE action_id = ?1 AND running IS NULL",
                [row.id.to_string()],
            )
        });
        n += gone.map_err(|e| e.to_string())? as u64;
    }
    Ok(n)
}
