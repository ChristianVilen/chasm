//! Bringing a worktree's uncommitted changes along as its session moves to
//! a new one ([`super::moving`]): staged, unstaged and untracked files, not
//! ignored ones.
//!
//! The old checkout isn't touched until the new one has every change and
//! the session's move is stored, so whatever fails before that leaves it as
//! it was. In order, with the agent stopped and the old checkout held:
//!
//! 1. The changes are kept under a ref of [`changeset::PREFIX`] named by
//!    the operation, `<op>-aside`, both as they are and as HEAD has them.
//! 2. They are worked out on the new worktree's commit, merged where the
//!    commits between changed a file too; a conflict ends the move. What
//!    they come to there is kept as `<op>-in`.
//! 3. They are written to the new worktree.
//! 4. The old checkout is looked at again: if anything there changed
//!    meanwhile, the new worktree goes back and it starts over.
//! 5. The session's move is stored.
//! 6. The old checkout's copy goes. A file written since stays.
//! 7. The refs go.
//!
//! Cut short before 5, the new worktree goes back to its commit; after it,
//! 6 is finished ([`settle_cut_short`]): when chasmd starts, else when the
//! operation is run again.

use chasm_worktree::changeset::{self, Dirty, Kept, Kind, Scan, Side};
use chasm_worktree::land::operation_under_way;
use chasm_worktree::rebase::{self, Back};

use super::land::{Hold, agent_at_work_or_starting};
use super::*;

/// How often changes that others write to meanwhile are taken again.
const TRIES: usize = 5;
/// How long something else may keep the old checkout.
const HOLD_WAIT: Duration = Duration::from_secs(10);

/// The old checkout's changes, written to the new worktree too.
pub(super) struct Brought<'a> {
    aside: Option<Kept>,
    from: PathBuf,
    to: PathBuf,
    op: ActionId,
    tools: Tools,
    /// Nothing else changes the old checkout until it is dropped.
    _hold: Hold<'a>,
}

fn reference(op: ActionId, what: &str) -> String {
    format!("{}{op}-{what}", changeset::PREFIX)
}

/// Why what `scan` found can't come along, whatever happens meanwhile.
fn refused(tools: &Tools, top: &Path, scan: &Scan) -> Result<Option<String>, String> {
    if let Some(marker) = operation_under_way(tools, top)? {
        let what = match marker {
            "MERGE_HEAD" => "a merge",
            "CHERRY_PICK_HEAD" => "a cherry-pick",
            _ => "a rebase",
        };
        return Ok(Some(format!("{what} is under way there")));
    }
    // Their commits aren't in the new worktree's copy of them.
    if let Some(file) = scan
        .files
        .iter()
        .find(|f| matches!(f.kind, Kind::Submodule { .. }))
    {
        return Ok(Some(format!("the submodule {} has changes", file.path)));
    }
    Ok(changeset::unkept(&scan.files))
}

/// Why the uncommitted changes `scan` found in the worktree at `top` can't
/// come along with `session`, if they can't. With `now`, an agent at work
/// there counts.
pub(super) fn blocked(
    shared: &Shared,
    tools: &Tools,
    top: &Path,
    scan: &Scan,
    session: SessionId,
    now: bool,
) -> Result<Option<String>, String> {
    if scan.files.is_empty() {
        return Ok(None);
    }
    if let Some(reason) = refused(tools, top, scan)? {
        return Ok(Some(reason));
    }
    if now && agent_at_work_or_starting(shared, top, Some(session))?.is_some() {
        return Ok(Some("another agent is at work there".to_owned()));
    }
    Ok(None)
}

/// Writes the uncommitted changes of the worktree at `from` to the new one
/// at `to`. On an error the new worktree has none of them; the old one is
/// as it was either way.
pub(super) fn bring<'a>(
    shared: &'a Arc<Shared>,
    op: &Op,
    session: SessionId,
    from: &Path,
    to: &Path,
) -> Result<Brought<'a>, String> {
    let tools = tools_of(shared, op)?;
    let mut hold = Hold::new(shared, op.id);
    let since = Instant::now();
    while let Err(reason) = hold.add(from, CheckoutRole::Source) {
        if since.elapsed() >= HOLD_WAIT {
            return Err(match reason {
                Rejection::WorktreeBusy {} => {
                    format!("something else is changing {}", from.display())
                }
                other => format!("{other:?}"),
            });
        }
        thread::sleep(Duration::from_millis(100));
    }
    // What an earlier run left.
    take_back(&tools, op.id, to)?;
    let brought = |aside| Brought {
        aside,
        from: from.to_owned(),
        to: to.to_owned(),
        op: op.id,
        tools: tools.clone(),
        _hold: hold,
    };
    for _ in 0..TRIES {
        let scan = changeset::scan(&tools, from).map_err(|e| e.message)?;
        if scan.files.is_empty() {
            return Ok(brought(None));
        }
        if let Some(reason) = blocked(shared, &tools, from, &scan, session, true)? {
            return Err(format!(
                "the uncommitted changes can't come along: {reason}"
            ));
        }
        let written = write(&tools, op.id, from, to, &scan);
        let same = match &written {
            Ok(_) => changeset::scan(&tools, from).map(|now| now.version == scan.version),
            Err(_) => Ok(false),
        };
        match (written, same) {
            (Ok(aside), Ok(true)) => return Ok(brought(Some(aside))),
            (Ok(_), Ok(false)) => take_back(&tools, op.id, to)?,
            (Ok(_), Err(e)) => {
                take_back(&tools, op.id, to)?;
                return Err(e.message);
            }
            (Err(e), _) => {
                // The error says what went wrong first.
                if let Err(back) = take_back(&tools, op.id, to) {
                    eprintln!(
                        "chasmd: taking changes back out of {}: {back}",
                        to.display()
                    );
                }
                return Err(e);
            }
        }
    }
    Err(format!(
        "files in {} kept changing while they were copied",
        from.display()
    ))
}

/// Keeps the changes `scan` found at `from` and writes them at `to`.
fn write(tools: &Tools, op: ActionId, from: &Path, to: &Path, scan: &Scan) -> Result<Kept, String> {
    let head = (scan.head.as_deref()).ok_or("the branch has no commit yet")?;
    let files: Vec<&Dirty> = scan.files.iter().collect();
    let changes = changeset::to_head(tools, from, Some(head), &files)?;
    let aside = changeset::keep(
        tools,
        from,
        &reference(op, "aside"),
        changes,
        Some(&files),
        &[head],
        now_ms(),
    )
    .map_err(|e| e.message)?;
    crate::kill_point("changes-kept");
    let onto = (changeset::scan(tools, to).map_err(|e| e.message)?.head)
        .ok_or("the new worktree has no commit")?;
    let changes =
        match rebase::put_back(tools, to, &aside, head, &onto, false).map_err(|e| e.message)? {
            Back::Ready { changes, .. } => changes,
            Back::Conflicts(files) => {
                return Err(format!(
                    "the uncommitted changes conflict with what the new branch starts from in {}",
                    files.join(", ")
                ));
            }
        };
    let put = changeset::keep(
        tools,
        to,
        &reference(op, "in"),
        changes,
        None,
        &[&onto],
        now_ms(),
    )
    .map_err(|e| e.message)?;
    crate::kill_point("changes-in-kept");
    changeset::put(tools, to, &put, Side::After).map_err(|e| e.to_string())?;
    crate::kill_point("changes-put");
    Ok(aside)
}

/// Takes what was written to the new worktree at `to` for operation `op`
/// out of it again and forgets the copies: the old checkout has it all.
fn take_back(tools: &Tools, op: ActionId, to: &Path) -> Result<(), String> {
    let put = changeset::load(tools, to, &reference(op, "in")).map_err(|e| e.message)?;
    if let Some(put) = put {
        changeset::put_rest(tools, to, &put, Side::Before).map_err(|e| e.to_string())?;
    }
    forget(tools, op, to)
}

fn forget(tools: &Tools, op: ActionId, dir: &Path) -> Result<(), String> {
    for what in ["in", "aside"] {
        changeset::forget(tools, dir, &reference(op, what)).map_err(|e| e.message)?;
    }
    Ok(())
}

/// Takes the changes `aside` out of the old checkout at `from`, which are
/// in the new worktree: the files left there, as they were written since.
fn clean(tools: &Tools, from: &Path, aside: &Kept) -> Result<Vec<String>, String> {
    changeset::put_rest(tools, from, aside, Side::After).map_err(|e| e.to_string())
}

impl Brought<'_> {
    /// How many files came along.
    pub fn files(&self) -> u32 {
        (self.aside.as_ref()).map_or(0, |aside| aside.changes.len() as u32)
    }

    /// The session has moved: the old checkout's copy goes. Returns what
    /// to say of files that stay there.
    pub fn moved(self) -> Option<String> {
        let aside = self.aside.as_ref()?;
        let warning = match clean(&self.tools, &self.from, aside) {
            Ok(left) if left.is_empty() => None,
            Ok(left) => Some(format!(
                "{} changed in {} while the session moved, and stayed there too",
                left.join(", "),
                self.from.display()
            )),
            Err(e) => Some(format!(
                "the changes are in the new worktree, and still in {}: {e}",
                self.from.display()
            )),
        };
        crate::kill_point("changes-cleaned");
        if let Err(e) = forget(&self.tools, self.op, &self.to) {
            eprintln!("chasmd: forgetting the changes of move {}: {e}", self.op);
        }
        warning
    }

    /// The session hasn't moved after all.
    pub fn stayed(self) -> Result<(), String> {
        take_back(&self.tools, self.op, &self.to)
    }
}

fn tools_of(shared: &Shared, op: &Op) -> Result<Tools, String> {
    let profile = crate::profile::of_project(shared, &op.project)?;
    tools_for(shared, &profile)
}

/// The operation's move, if it was to bring changes along to a worktree of
/// its own.
fn brings(op: &Op) -> Option<(&moving::Moving, &CreatePlan)> {
    match (&op.request.moving, &op.plan) {
        (Some(moving), Plan::Create(plan)) if moving.with_changes => Some((moving, plan)),
        _ => None,
    }
}

/// Finishes what `op`, cut short, had begun with the changes it brings: a
/// session that has moved leaves none in the old checkout, one that hasn't
/// none in the new worktree.
pub(super) fn settle_cut_short(shared: &Shared, op: &Op) -> Result<(), String> {
    let Some((moving, plan)) = brings(op) else {
        return Ok(());
    };
    let tools = tools_of(shared, op)?;
    // The refs are the repository's, whichever worktrees are left.
    let root = &plan.main_root;
    if !op.moved {
        return match plan.path.is_dir() {
            true => take_back(&tools, op.id, &plan.path),
            false => forget(&tools, op.id, root),
        };
    }
    let aside = changeset::load(&tools, root, &reference(op.id, "aside")).map_err(|e| e.message)?;
    if let Some(aside) = aside
        && moving.from_path.is_dir()
    {
        let left = clean(&tools, &moving.from_path, &aside)?;
        if !left.is_empty() {
            eprintln!(
                "chasmd: move {}: {} changed since and stay in {}",
                op.id,
                left.join(", "),
                moving.from_path.display()
            );
        }
    }
    forget(&tools, op.id, root)
}

/// Forgets the copies of `op`, whose new worktree is gone: the old checkout
/// was never touched.
pub(super) fn given_up(op: &Op, tools: &Tools) {
    if let Some((_, plan)) = brings(op)
        && let Err(e) = forget(tools, op.id, &plan.main_root)
    {
        eprintln!("chasmd: forgetting the changes of move {}: {e}", op.id);
    }
}
