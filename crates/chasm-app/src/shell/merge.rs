//! Merging the selected worktree into its base, as `chasm worktree merge
//! --rebase` does: chasmd runs it, and a toast says it merged, or the banner
//! why it didn't. A merge that would conflict changes nothing. A merged
//! worktree stays; the toast offers the Remove worktree sheet, which asks
//! before stopping anything running in it. `merge-and-remove-worktree` runs
//! the merge from that sheet instead, which removes the worktree after it.

use super::*;

/// How many conflicted files a notice names.
const NAMED: usize = 3;

impl Shell {
    /// Why the selected worktree can't be merged now; `None` if it can.
    pub(super) fn merge_blocked(&self) -> Option<&'static str> {
        self.branch_blocked(
            "The main worktree has no base to merge into.",
            "HEAD is detached: no branch to merge.",
        )
    }

    /// Asks chasmd to merge the selected worktree into its base.
    pub(super) fn merge_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(worktree) = self.selected_worktree() else {
            return;
        };
        let label = (self.model.projects.iter())
            .flat_map(|p| &p.worktrees)
            .find(|t| t.path == worktree.path)
            .map_or_else(
                || crate::paths::basename(&worktree.path).to_owned(),
                |t| t.label.clone(),
            );
        self.notice = None;
        let action = Action::MergeWorktree {
            worktree: worktree.clone(),
            into: None,
            rebase: Some(true),
            no_verify: false,
            from: None,
            remove: false,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.merging.insert(
            id,
            Merging {
                worktree,
                label: label.clone(),
            },
        );
        let this = cx.weak_entity();
        self.hub
            .update(cx, |hub, _| hub.on_acked(id, this, Self::worktree_merged));
        self.hint(format!("Merging {label}…"), cx);
    }

    /// chasmd answered the merge `id`.
    fn worktree_merged(&mut self, id: ActionId, result: ActResult, cx: &mut Context<Self>) {
        let Some(merging) = self.merging.remove(&id) else {
            return;
        };
        self.hint = None;
        match &result {
            ActResult::Done {
                created:
                    Some(Created::Merged {
                        branch,
                        into,
                        moved: false,
                        ..
                    }),
                ..
            } => {
                self.notice = Some(Notice::Failed(format!(
                    "Couldn't merge {}: nothing to merge: {into} has every commit of {branch}.",
                    merging.label
                )));
            }
            ActResult::Done {
                created:
                    Some(Created::Merged {
                        branch,
                        into,
                        commits,
                        rebased,
                        ..
                    }),
                ..
            } => {
                self.toast(
                    merged(branch, into, *commits, *rebased),
                    Some(ToastAction::Remove(merging.worktree)),
                    cx,
                );
            }
            ActResult::Done { .. } => {}
            ActResult::Rejected {
                reason: Rejection::MergeConflict { into, conflicts },
            } => self.notice = Some(Notice::Failed(conflicted(&merging.label, into, conflicts))),
            ActResult::Rejected { reason } => {
                self.notice = Some(Notice::Failed(format!(
                    "Couldn't merge {}: {}.",
                    merging.label,
                    describe(reason)
                )));
            }
        }
        cx.notify();
    }
}

/// A merge chasmd is running.
pub(super) struct Merging {
    pub(super) worktree: WorktreeRef,
    /// What the sidebar calls the worktree.
    label: String,
}

/// What a finished merge says.
pub(crate) fn merged(branch: &str, into: &str, commits: Option<u64>, rebased: bool) -> String {
    let commits = match commits {
        Some(1) => ", 1 commit".to_owned(),
        Some(n) => format!(", {n} commits"),
        None => String::new(),
    };
    let rebased = if rebased {
        format!(" after rebasing it onto {into}")
    } else {
        String::new()
    };
    format!("Merged {branch} into {into}{commits}{rebased}.")
}

/// What a merge refused for a conflicting rebase says.
pub(crate) fn conflicted(label: &str, into: &str, conflicts: &[String]) -> String {
    let files = match conflicts.len() {
        0 => String::new(),
        n if n <= NAMED => format!(" in {}", conflicts.join(", ")),
        n => format!(
            " in {} and {} more",
            conflicts[..NAMED].join(", "),
            n - NAMED
        ),
    };
    format!(
        "Couldn't merge {label}: it conflicts with {into}{files}. Nothing changed. Rebase it \
         onto {into} first and resolve the conflict there, then merge again."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merge_says_what_went_in() {
        assert_eq!(
            merged("fix/x", "main", Some(3), false),
            "Merged fix/x into main, 3 commits."
        );
        assert_eq!(
            merged("fix/x", "main", Some(1), true),
            "Merged fix/x into main, 1 commit after rebasing it onto main."
        );
        assert_eq!(
            merged("fix/x", "dev", None, false),
            "Merged fix/x into dev."
        );
    }

    #[test]
    fn a_conflicting_merge_says_nothing_changed_and_to_rebase() {
        let files = |n: usize| (1..=n).map(|i| format!("f{i}")).collect::<Vec<_>>();
        assert_eq!(
            conflicted("x", "main", &files(2)),
            "Couldn't merge x: it conflicts with main in f1, f2. Nothing changed. Rebase it \
             onto main first and resolve the conflict there, then merge again."
        );
        assert!(conflicted("x", "main", &files(5)).contains("in f1, f2, f3 and 2 more."));
        assert!(conflicted("x", "main", &[]).contains("conflicts with main. Nothing"));
    }
}
