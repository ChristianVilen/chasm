//! Rebasing the selected worktree onto its base, as `chasm worktree rebase`
//! does: chasmd runs it, and a toast says it rebased, or the banner why it
//! didn't. A conflict stops
//! the rebase and leaves it in the worktree, as the CLI does; the banner
//! names the files and offers a terminal there to resolve it.

use chasm_protocol::SessionStatus;

use super::*;

/// How many conflicted files a notice names.
const NAMED: usize = 3;

/// What keeps a worktree's branch from being rebased now, or merged unless
/// [it doesn't](Self::stops_merge).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BranchBusy {
    Rebasing,
    Merging,
    Updating,
    /// An agent in it runs a turn.
    Turn,
}

impl BranchBusy {
    /// Whether it keeps the branch from being merged too. chasmd says when
    /// a merge has to ask about an agent at work.
    pub(super) fn stops_merge(&self) -> bool {
        *self != Self::Turn
    }

    /// It, as a command's reason says it.
    pub(super) fn sentence(self) -> &'static str {
        match self {
            Self::Rebasing => "It is being rebased.",
            Self::Merging => "It is being merged.",
            Self::Updating => "It is being updated.",
            Self::Turn => "An agent in this worktree is running a turn.",
        }
    }

    /// It, as a menu item's detail says it.
    pub(super) fn short(self) -> &'static str {
        match self {
            Self::Rebasing => "rebasing",
            Self::Merging => "merging",
            Self::Updating => "updating",
            Self::Turn => "turn running",
        }
    }
}

impl Shell {
    /// Why the selected worktree can't be rebased now; `None` if it can.
    pub(super) fn rebase_blocked(&self) -> Option<&'static str> {
        self.branch_blocked(
            "The main worktree has no base to rebase onto.",
            "HEAD is detached: no branch to rebase.",
        )
        .or_else(|| self.selected_busy(|_| true))
    }

    /// What keeps the selected worktree's branch as it is, if it `counts`.
    pub(super) fn selected_busy(
        &self,
        counts: impl FnOnce(&BranchBusy) -> bool,
    ) -> Option<&'static str> {
        (self.selected_worktree())
            .and_then(|w| self.branch_busy(&w))
            .filter(counts)
            .map(BranchBusy::sentence)
    }

    /// Why the selected worktree has no branch to rebase or merge, saying
    /// `main` of the main worktree and `detached` of a detached HEAD;
    /// `None` if it has.
    pub(super) fn branch_blocked(
        &self,
        main: &'static str,
        detached: &'static str,
    ) -> Option<&'static str> {
        let Some(w) = self.selected_worktree() else {
            return Some("Not in a git worktree.");
        };
        let Some((_, group)) = self.model.worktree(&w) else {
            return Some("The selected worktree is no longer listed.");
        };
        if group.folder {
            return Some("A folder project's folder isn't a git worktree.");
        }
        if group.main {
            return Some(main);
        }
        group.detached.then_some(detached)
    }

    /// What keeps `w`'s branch from being rebased or merged now, besides
    /// being the main worktree's or detached; `None` if nothing does.
    pub(super) fn branch_busy(&self, w: &WorktreeRef) -> Option<BranchBusy> {
        if self.rebasing.values().any(|r| r.worktree == *w) {
            return Some(BranchBusy::Rebasing);
        }
        if self.updating.values().any(|u| u.worktree == *w) {
            return Some(BranchBusy::Updating);
        }
        if self.merging.values().any(|m| m.worktree == *w)
            || self
                .model
                .merges
                .values()
                .any(|m| m.active() && m.worktree == *w)
        {
            return Some(BranchBusy::Merging);
        }
        let busy = |status: &SessionStatus| {
            matches!(
                status,
                SessionStatus::Working {} | SessionStatus::Blocked {}
            )
        };
        let (_, group) = self.model.worktree(w)?;
        group
            .agents
            .iter()
            .any(|a| busy(&a.status))
            .then_some(BranchBusy::Turn)
    }

    /// Asks chasmd to rebase the selected worktree onto its base.
    pub(super) fn rebase_worktree(&mut self, cx: &mut Context<Self>) {
        if let Some(worktree) = self.selected_worktree() {
            self.rebase_worktree_in(worktree, cx);
        }
    }

    /// Asks chasmd to rebase `worktree` onto its base.
    pub(super) fn rebase_worktree_in(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.start_rebase(worktree, None, cx);
    }

    /// [`Self::rebase_worktree_in`]; with `seen`, as the changes panel asks,
    /// uncommitted changes are set aside meanwhile, and it can be undone.
    pub(super) fn start_rebase(
        &mut self,
        worktree: WorktreeRef,
        seen: Option<chasm_protocol::SeenRebase>,
        cx: &mut Context<Self>,
    ) {
        let from_panel = seen.is_some();
        let label = self.model.worktree(&worktree).map_or_else(
            || crate::paths::basename(&worktree.path).to_owned(),
            |(_, group)| group.label.clone(),
        );
        self.notice = None;
        let action = Action::RebaseWorktree {
            worktree: worktree.clone(),
            onto: None,
            from: None,
            set_aside: seen,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.rebasing.insert(
            id,
            Rebasing {
                worktree,
                label: label.clone(),
                from_panel,
            },
        );
        let this = cx.weak_entity();
        self.hub
            .update(cx, |hub, _| hub.on_acked(id, this, Self::worktree_rebased));
        // The panel says so itself.
        if !from_panel {
            self.hint(format!("Rebasing {label}…"), cx);
        }
        cx.notify();
    }

    /// chasmd answered the rebase `id`.
    fn worktree_rebased(&mut self, id: ActionId, result: ActResult, cx: &mut Context<Self>) {
        let Some(rebasing) = self.rebasing.remove(&id) else {
            return;
        };
        self.hint = None;
        if rebasing.from_panel && self.panel_rebased(id, &rebasing, &result, cx) {
            return cx.notify();
        }
        match &result {
            ActResult::Done {
                created:
                    Some(Created::Rebased {
                        branch,
                        onto,
                        moved,
                        commits,
                        ..
                    }),
                ..
            } => {
                self.toast(rebased(branch, onto, *moved, *commits), None, cx);
            }
            ActResult::Done { .. } => {}
            ActResult::Rejected {
                reason:
                    Rejection::RebaseStopped {
                        onto, conflicts, ..
                    },
            } => {
                self.notice = Some(Notice::RebaseStopped {
                    text: stopped(&rebasing.label, onto, conflicts),
                    worktree: rebasing.worktree,
                });
            }
            ActResult::Rejected { reason } => {
                self.notice = Some(Notice::Failed(format!(
                    "Couldn't rebase {}: {}.",
                    rebasing.label,
                    describe(reason)
                )));
            }
        }
        cx.notify();
    }

    /// Tells the changes panel how the rebase `id` it asked for ended, and
    /// says that one that finished did; false if there is more to say.
    fn panel_rebased(
        &mut self,
        id: ActionId,
        rebasing: &Rebasing,
        result: &ActResult,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(view) = self.changes.as_ref().map(|c| c.view.clone()) else {
            return false;
        };
        let mut said = None;
        let mut kept = None;
        if let ActResult::Done {
            created:
                Some(Created::Rebased {
                    onto,
                    moved: true,
                    commits,
                    set_aside,
                    ..
                }),
            ..
        } = result
        {
            kept = set_aside.as_deref();
            said = Some(crate::changes::rebased(*commits, onto));
        }
        view.update(cx, |view, cx| view.rebased(id, said.clone(), kept, cx));
        if let Some(said) = said {
            let text = match kept {
                Some(chasm_protocol::Returned::Kept { .. }) => {
                    format!("{said}, changes still set aside")
                }
                _ => said.clone(),
            };
            let undo = crate::changes::GitUndo {
                worktree: rebasing.worktree.clone(),
                id,
                rebase: true,
                said,
            };
            self.toast(text, Some(ToastAction::UndoGit(undo)), cx);
            return true;
        }
        // The panel shows where it stopped, while it shows that worktree.
        let stopped = matches!(
            result,
            ActResult::Rejected {
                reason: Rejection::RebaseStopped { .. }
            }
        );
        let shown = self.shown_changes().is_some()
            && self.selected_worktree().as_ref() == Some(&rebasing.worktree);
        if stopped && shown {
            view.update(cx, |view, cx| view.rebase_stopped(cx));
        }
        stopped && shown
    }
}

/// A rebase chasmd is running.
pub(super) struct Rebasing {
    worktree: WorktreeRef,
    /// What the sidebar calls the worktree.
    label: String,
    /// The changes panel asked for it.
    from_panel: bool,
}

/// What a finished rebase says.
fn rebased(branch: &str, onto: &str, moved: bool, commits: Option<u64>) -> String {
    if !moved {
        return format!("{branch} is already up to date with {onto}.");
    }
    match commits {
        Some(1) => format!("Rebased {branch} onto {onto}, 1 commit."),
        Some(n) => format!("Rebased {branch} onto {onto}, {n} commits."),
        None => format!("Rebased {branch} onto {onto}."),
    }
}

/// What a rebase stopped at a conflict says.
fn stopped(label: &str, onto: &str, conflicts: &[String]) -> String {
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
        "Rebasing {label} onto {onto} stopped at a conflict{files}. It is left in progress: \
         resolve it and run `git rebase --continue`, or `git rebase --abort`."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_rebase_names_a_few_conflicts() {
        let files = |n: usize| (1..=n).map(|i| format!("f{i}")).collect::<Vec<_>>();
        assert!(stopped("x", "main", &files(2)).starts_with(
            "Rebasing x onto main stopped at a conflict in f1, f2. It is left in progress"
        ));
        assert!(
            stopped("x", "main", &files(5)).contains("conflict in f1, f2, f3 and 2 more. It is")
        );
        assert!(stopped("x", "main", &[]).contains("conflict. It is"));
    }
}
