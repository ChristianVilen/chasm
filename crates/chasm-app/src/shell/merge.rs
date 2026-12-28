//! Merging the selected worktree into its base, as `chasm worktree merge
//! --rebase` does: chasmd runs it, and a toast says it merged, or the banner
//! why it didn't. A merge that would conflict changes nothing. A merged
//! worktree stays; the toast offers the Remove worktree sheet, which asks
//! before stopping anything running in it. `merge-and-remove-worktree` runs
//! the merge from that sheet instead, which removes the worktree after it.

use super::rebase::BranchBusy;
use super::*;
use crate::sidebar::merge::{Follow, Merge};
use crate::sidebar::model::{Setup, setup_tag};
use crate::sidebar::{WorktreeOp, WorktreeOpState};
use chasm_protocol::{BusyAgent, BusyReason, DiffStat, MergeState, WorktreeMergeRow};
use std::time::{Duration, Instant};

/// How many conflicted files a notice names.
const NAMED: usize = 3;
/// How soon after the user asked for a merge a sheet may ask about it.
const ASK_AT_ONCE: Duration = Duration::from_secs(3);

impl Shell {
    /// Why the selected worktree can't be merged now; `None` if it can.
    pub(super) fn merge_blocked(&self) -> Option<&'static str> {
        self.branch_blocked(
            "The main worktree has no base to merge into.",
            "HEAD is detached: no branch to merge.",
        )
        .or_else(|| self.selected_busy(BranchBusy::stops_merge))
    }

    /// Why the selected worktree can't be merged and removed now; `None` if
    /// it can. An agent at work there would lose its directory.
    pub(super) fn merge_and_remove_blocked(&self) -> Option<&'static str> {
        self.merge_blocked()
            .or_else(|| self.selected_busy(|_| true))
    }

    /// Asks chasmd to merge the selected worktree into its base.
    pub(super) fn merge_worktree(&mut self, cx: &mut Context<Self>) {
        if let Some(worktree) = self.selected_worktree() {
            self.merge_worktree_in(worktree, cx);
        }
    }

    /// Asks chasmd to merge `worktree` into its base, keeping it.
    pub(super) fn merge_worktree_in(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        self.start_merge(worktree, false, cx);
    }

    /// [`Self::merge_worktree_in`], with `rebase_busy` once the user agreed
    /// to a rebase under the agents at work there.
    pub(super) fn start_merge(
        &mut self,
        worktree: WorktreeRef,
        rebase_busy: bool,
        cx: &mut Context<Self>,
    ) {
        let label = self.model.worktree(&worktree).map_or_else(
            || crate::paths::basename(&worktree.path).to_owned(),
            |(_, group)| group.label.clone(),
        );
        self.notice = None;
        let action = Action::MergeWorktree {
            wait: false,
            worktree: worktree.clone(),
            into: None,
            rebase: None,
            no_verify: false,
            from: None,
            remove: false,
            rebase_busy,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        let merging = Merging {
            worktree,
            label,
            asked: Instant::now(),
        };
        self.merging.insert(id, merging);
        let this = cx.weak_entity();
        self.hub
            .update(cx, |hub, _| hub.on_acked(id, this, Self::worktree_merged));
        cx.notify();
    }

    /// The merge of `worktree` chasmd tells of, unless there is nothing
    /// left to say of it: the latest asked for that is still about what the
    /// worktree holds, as one that landed stays for its target's count
    /// while the next runs or the work goes on.
    pub(super) fn worktree_merge(&self, worktree: &WorktreeRef) -> Option<&WorktreeMergeRow> {
        let (_, group) = self.model.worktree(worktree)?;
        let clean = group.uncommitted.is_none_or(|d| d == DiffStat::default());
        let stands = |m: &WorktreeMergeRow| match &m.state {
            // Its rebase may have the branch detached.
            MergeState::Running { .. } => true,
            _ if group.label != m.branch => false,
            MergeState::Queued { .. } => true,
            // Its commits may have got there some other way since.
            MergeState::Failed(_) => {
                group.base.as_ref() != Some(&m.into)
                    || group.diff.is_none()
                    || group.commits > 0
                    || !clean
            }
            // It holds nothing else yet.
            MergeState::Landed { removed, head, .. } => {
                let same = match (head, &group.head) {
                    (Some(landed), Some(head)) => landed == head,
                    _ => true,
                };
                !removed && same && clean
            }
        };
        (self.model.merges.values())
            .filter(|m| m.worktree == *worktree && stands(m))
            .max_by_key(|m| (m.asked_ms, m.id))
    }

    fn merge_shown(&self, row: &WorktreeMergeRow) -> Merge {
        Merge {
            row: row.clone(),
            follow: Follow::of(row, row.from.and_then(|id| self.model.agent(id))),
        }
    }

    /// The merges, removals and setups the sidebar shows on their worktrees'
    /// lines: chasmd's merges, wherever they were started, those
    /// this window sent before chasmd admits them, and the removals this
    /// window runs, which may merge first.
    pub(super) fn worktree_ops(&self, cx: &App) -> HashMap<WorktreeRef, WorktreeOp> {
        let merging = |detail| WorktreeOp {
            state: WorktreeOpState::Merging,
            detail,
            sheet: false,
            merge: None,
        };
        // Oldest first: a worktree says its latest.
        let mut ops: HashMap<_, _> = (self.model.setups.iter())
            .filter(|row| !crate::sidebar::model::only_moves(row))
            .map(|row| {
                let op = WorktreeOp {
                    state: WorktreeOpState::Setup(Setup::of(row)),
                    detail: setup_tag(row),
                    sheet: false,
                    merge: None,
                };
                (row.worktree(), op)
            })
            .collect();
        for m in self.model.merges.values() {
            if (ops.get(&m.worktree)).is_some_and(|op: &WorktreeOp| op.merge.is_some()) {
                continue;
            }
            if let Some(m) = self.worktree_merge(&m.worktree) {
                let detail = format!("Merging {} into {}", m.branch, m.into);
                let op = WorktreeOp {
                    merge: Some(self.merge_shown(m)),
                    ..merging(detail)
                };
                ops.insert(m.worktree.clone(), op);
            }
        }
        for m in self.merging.values() {
            let known = (ops.get(&m.worktree))
                .and_then(|op| op.merge.as_ref())
                .is_some_and(|m| m.row.active());
            if !known {
                let op = merging(format!("Merging {}", m.label));
                ops.insert(m.worktree.clone(), op);
            }
        }
        for u in self.updating.values() {
            ops.entry(u.worktree.clone()).or_insert_with(|| WorktreeOp {
                state: WorktreeOpState::Updating,
                detail: format!("Updating {}", u.label),
                sheet: false,
                merge: None,
            });
        }
        // The merge a removal runs first shows as any other does.
        let with_merge = |mut op: WorktreeOp, ops: &HashMap<WorktreeRef, WorktreeOp>, w| {
            if op.state == WorktreeOpState::Merging {
                op.merge = (ops.get(w))
                    .and_then(|op| op.merge.clone())
                    .filter(|m| m.row.active());
            }
            op
        };
        for (worktree, (view, _)) in &self.background_removals {
            let op = with_merge(view.read(cx).sidebar_op(cx), &ops, worktree);
            ops.insert(worktree.clone(), op);
        }
        // One brought back to the sheet goes on under it.
        let shown =
            (self.sheet.as_ref()).and_then(|(v, _)| v.clone().downcast::<RemoveWorktree>().ok());
        if let Some(view) = shown.filter(|v| v.read(cx).in_progress()) {
            let view = view.read(cx);
            let op = with_merge(view.sidebar_op(cx), &ops, view.worktree());
            ops.insert(view.worktree().clone(), op);
        }
        ops
    }

    /// chasmd answered the merge `id`.
    fn worktree_merged(&mut self, id: ActionId, result: ActResult, cx: &mut Context<Self>) {
        let Some(merging) = self.merging.remove(&id) else {
            return;
        };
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
                let text = merged(branch, into, *commits, *rebased);
                self.toast_merged(merging.worktree, text, cx);
            }
            ActResult::Done { .. } => {}
            ActResult::Rejected {
                reason: Rejection::MergeConflict { into, conflicts },
            } => self.notice = Some(Notice::Failed(conflicted(&merging.label, into, conflicts))),
            ActResult::Rejected {
                reason:
                    Rejection::Busy {
                        reason,
                        agent:
                            Some(BusyAgent {
                                session,
                                rebase_onto: Some(onto),
                                ..
                            }),
                    },
            } => {
                let asked = BusyMerge {
                    worktree: merging.worktree,
                    label: merging.label,
                    busy: self.busy_clause(*session, reason),
                    onto: onto.clone(),
                };
                // The base can move while the checks run, long after the
                // user turned to something else: a sheet would take the
                // keys they are typing.
                if merging.asked.elapsed() < ASK_AT_ONCE && !self.modal_open() {
                    self.pending_sheet = Some(PendingSheet::RebaseBusy(asked));
                } else {
                    self.notice = Some(Notice::RebaseBusy(asked));
                }
            }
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

    /// Says that `worktree` merged, and offers to remove it. chasmd removes
    /// that of an automation's run by itself, and the run's page says that it
    /// merged.
    pub(super) fn toast_merged(
        &mut self,
        worktree: WorktreeRef,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if self.run_at(&worktree).is_none() {
            return self.toast(text, Some(ToastAction::Remove(worktree)), cx);
        }
        if !self.tells_of(&worktree) {
            self.toast(text, None, cx);
        }
    }

    /// What the agent of `session`, which `reason` keeps at work, does, as a
    /// clause.
    pub(super) fn busy_clause(&self, session: SessionId, reason: &BusyReason) -> String {
        let who = match self.model.agent(session) {
            Some(agent) => format!("“{}”", agent.title),
            None => "an agent".to_owned(),
        };
        let does = match reason {
            BusyReason::Request {} => "is waiting for your answer",
            _ => "is running a turn",
        };
        format!("{who} {does}")
    }
}

/// A merge chasmd is running.
pub(super) struct Merging {
    pub(super) worktree: WorktreeRef,
    /// What the sidebar calls the worktree.
    label: String,
    asked: Instant,
}

/// A merge chasmd refused until the user agrees to a rebase under an agent
/// at work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BusyMerge {
    pub(super) worktree: WorktreeRef,
    pub(super) label: String,
    /// What the agent does, a clause.
    pub(super) busy: String,
    /// The branch it is rebased onto and merged into.
    pub(super) onto: String,
}

impl BusyMerge {
    /// It, as the banner says it.
    pub(super) fn waiting(self) -> String {
        format!(
            "Merging {} now has to rebase it onto {}, but {} there.",
            self.label, self.onto, self.busy
        )
    }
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

/// " in a.rs, b.rs, c.rs and 2 more", of the files in conflict; nothing if
/// they aren't known.
pub(super) fn in_files(conflicts: &[String]) -> String {
    match conflicts.len() {
        0 => String::new(),
        n if n <= NAMED => format!(" in {}", conflicts.join(", ")),
        n => format!(
            " in {} and {} more",
            conflicts[..NAMED].join(", "),
            n - NAMED
        ),
    }
}

/// What a merge refused for a conflicting rebase says.
pub(crate) fn conflicted(label: &str, into: &str, conflicts: &[String]) -> String {
    let files = in_files(conflicts);
    format!(
        "Couldn't merge {label}: it conflicts with {into}{files}. Nothing changed. Rebase it \
         onto {into} first and resolve the conflict there, then merge again."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefix::Cmd;
    use crate::shell::sidebar_view::tests::{index_events, mount, rows};
    use crate::sidebar::model::tests::{project, worktree};
    use chasm_protocol::{FetchBody, FetchReq};
    use gpui::{TestAppContext, VisualTestContext};

    fn shared_rows() -> Vec<Row> {
        let mut rows = rows(2, 0);
        let linked = rows
            .iter_mut()
            .find_map(|row| match row {
                Row::Worktree(w) if w.path == "/w/1" => Some(w),
                _ => None,
            })
            .unwrap();
        linked.base = Some("develop".into());
        rows.extend([
            project("other", "A different project", "/w/1"),
            worktree("other", "/w/1", Some("other-main"), true),
        ]);
        rows
    }

    fn answer_inspection(
        hub: &Entity<SyncHub>,
        token: &str,
        untracked: &[&str],
        cx: &mut VisualTestContext,
    ) {
        hub.update(cx, |hub, cx| {
            let req = hub
                .asked()
                .iter()
                .rev()
                .find_map(|(id, req)| {
                    matches!(req, FetchReq::InspectWorktree { .. }).then_some(*id)
                })
                .unwrap();
            let inspection = serde_json::from_value(serde_json::json!({
                "path": "/w/1", "branch": "branch-001", "unpushed_count": 0,
                "upstream": {"None": {}}, "token": token, "untracked": untracked,
            }))
            .unwrap();
            hub.answer(req, Ok(FetchBody::InspectWorktree { inspection }), cx);
        });
        cx.run_until_parked();
    }

    /// The worktree the tests merge and remove.
    fn w1() -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/1".into(),
        }
    }

    fn start_merge(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Shell>,
        Entity<SyncHub>,
        ActionId,
        &mut VisualTestContext,
    ) {
        start(true, cx)
    }

    /// Starts removal of clean `/w/1`, confirming only a requested merge.
    fn start(
        merge: bool,
        cx: &mut TestAppContext,
    ) -> (
        Entity<Shell>,
        Entity<SyncHub>,
        ActionId,
        &mut VisualTestContext,
    ) {
        cx.update(crate::remove_worktree::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, shared_rows()), cx);
            hub.apply_events(workspace, cx);
            assert!(hub.state().can_act());
        });
        let target = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/1".into(),
        };
        let cmd = if merge {
            Cmd::MergeAndRemoveWorktree
        } else {
            Cmd::RemoveWorktree
        };
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.worktree = Some(target.clone());
                shell.run(cmd, window, cx);
            });
        });
        cx.run_until_parked();
        assert_removal_sheet(
            &shell,
            &hub,
            &target,
            "branch-001",
            merge.then_some("develop"),
            cx,
        );
        answer_inspection(&hub, "before", &[], cx);
        if merge {
            cx.simulate_keystrokes("enter");
        }
        let id = hub.read_with(cx, |hub, _| {
            hub.acted()
                .iter()
                .find_map(|(id, a)| {
                    matches!(
                        a,
                        Action::MergeWorktree {
                            worktree,
                            into: None,
                            no_verify: false,
                            ..
                        } | Action::RemoveWorktree { worktree, .. } if worktree == &target
                    )
                    .then_some(*id)
                })
                .unwrap()
        });
        shell.read_with(cx, |s, _| {
            assert!(!s.modal_open());
            assert_eq!(s.background_removals.len(), 1);
        });
        (shell, hub, id, cx)
    }

    fn ack(hub: &Entity<SyncHub>, id: ActionId, result: ActResult, cx: &mut VisualTestContext) {
        hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![chasm_client::Event::Ack {
                    action_id: id,
                    result,
                }],
                cx,
            );
        });
        cx.run_until_parked();
    }

    fn done() -> ActResult {
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    }

    fn assert_removal_sheet(
        shell: &Entity<Shell>,
        hub: &Entity<SyncHub>,
        target: &WorktreeRef,
        name: &str,
        base: Option<&str>,
        cx: &mut VisualTestContext,
    ) {
        // Its opening check runs out of sight, on the worktree's line.
        shell.read_with(cx, |s, cx| {
            assert!(!s.modal_open());
            let sheet = &s.background_removals[target].0;
            assert!(sheet.read(cx).opening());
            assert_eq!(sheet.read(cx).review_labels(), (name, base));
        });
        hub.read_with(cx, |h, _| {
            assert!(matches!(
                h.asked().iter().rev().find(|(_, request)| matches!(request, FetchReq::InspectWorktree { .. })),
                Some((_, FetchReq::InspectWorktree { worktree })) if worktree == target
            ));
        });
    }

    #[gpui::test]
    fn worktree_commands_keep_the_selected_project_at_a_shared_path(cx: &mut TestAppContext) {
        cx.update(crate::remove_worktree::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |h, cx| {
            let index = h.handle(&Topic::Index {}).unwrap();
            h.apply_events(index_events(index, true, 0, shared_rows()), cx);
            h.apply_events(workspace, cx);
        });

        for (project, blocked) in [
            ("p", None),
            (
                "missing",
                Some("The selected worktree is no longer listed."),
            ),
        ] {
            let target = WorktreeRef {
                project: ProjectId(project.into()),
                path: "/w/1".into(),
            };
            shell.update(cx, |s, _| {
                s.worktree = Some(target.clone());
                assert_eq!(s.rebase_blocked(), blocked);
                assert_eq!(s.merge_blocked(), blocked);
            });
            for cmd in [Cmd::RebaseWorktree, Cmd::MergeWorktree] {
                let before = hub.read_with(cx, |h, _| h.acted().len());
                cx.update(|window, cx| shell.update(cx, |s, cx| s.run(cmd, window, cx)));
                if let Some(why) = blocked {
                    assert_eq!(hub.read_with(cx, |h, _| h.acted().len()), before);
                    shell.read_with(cx, |s, _| {
                        assert_eq!(s.hint.as_ref().unwrap().0.as_ref(), why)
                    });
                    continue;
                }
                let id = hub.read_with(cx, |h, _| {
                    let (id, action) = h.acted().last().unwrap();
                    match (cmd, action) {
                        (
                            Cmd::RebaseWorktree,
                            Action::RebaseWorktree {
                                worktree,
                                onto: None,
                                ..
                            },
                        )
                        | (
                            Cmd::MergeWorktree,
                            Action::MergeWorktree {
                                worktree,
                                into: None,
                                ..
                            },
                        ) => assert_eq!(worktree, &target),
                        _ => panic!("unexpected action: {action:?}"),
                    }
                    *id
                });
                ack(
                    &hub,
                    id,
                    ActResult::Rejected {
                        reason: Rejection::Unsupported {},
                    },
                    cx,
                );
                let verb = if cmd == Cmd::RebaseWorktree {
                    "rebase"
                } else {
                    "merge"
                };
                assert!(shell.read_with(cx, |s, _| {
                    s.notice
                        .clone()
                        .unwrap()
                        .into_text()
                        .starts_with(&format!("Couldn't {verb} branch-001:"))
                }));
            }
            if let Some(why) = blocked {
                let before = hub.read_with(cx, |h, _| h.asked().len());
                for cmd in [Cmd::RemoveWorktree, Cmd::MergeAndRemoveWorktree] {
                    cx.update(|window, cx| shell.update(cx, |s, cx| s.run(cmd, window, cx)));
                    cx.run_until_parked();
                    shell.read_with(cx, |s, _| {
                        assert!(!s.modal_open());
                        assert_eq!(s.hint.as_ref().unwrap().0.as_ref(), why);
                    });
                    assert_eq!(hub.read_with(cx, |h, _| h.asked().len()), before);
                }
            } else {
                cx.update(|window, cx| {
                    shell.update(cx, |s, cx| s.run(Cmd::RemoveWorktree, window, cx))
                });
                cx.run_until_parked();
                assert_removal_sheet(&shell, &hub, &target, "branch-001", None, cx);
                answer_inspection(&hub, "direct", &[], cx);
                let removal = hub.read_with(cx, |h, _| {
                    let (id, action) = h.acted().last().unwrap();
                    assert!(
                        matches!(action, Action::RemoveWorktree { worktree, token, .. }
                        if worktree == &target && token == "direct")
                    );
                    *id
                });
                ack(&hub, removal, done(), cx);
            }
        }

        let missing = shell.read_with(cx, |s, _| s.selected_worktree().unwrap());
        // The target can disappear after the menu has queued the sheet.
        shell.update(cx, |s, cx| {
            s.pending_sheet = Some(PendingSheet::Remove {
                worktree: missing.clone(),
                merge: true,
            });
            cx.notify();
        });
        cx.run_until_parked();
        assert_removal_sheet(&shell, &hub, &missing, "1", Some("its base"), cx);
    }

    fn open_details(cx: &mut VisualTestContext) {
        let button = cx
            .debug_bounds("worktree-op-/w/1")
            .expect("the worktree's line shows the removal");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// A worktree with nothing open leaves its project's closed fold while
    /// a merge of it runs, as the sidebar draws it.
    #[gpui::test]
    fn a_merge_keeps_a_quiet_worktree_out_of_its_fold(cx: &mut TestAppContext) {
        use crate::sidebar::model::tests::worktree;
        use chasm_protocol::{Op, ServerMsg, SubId};
        let (_shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |h, _| h.handle(&Topic::Index {}).unwrap());
        let mut listed = rows(1, 0);
        listed.push(worktree("p", "/quiet", Some("quiet"), false));
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |h, cx| {
            h.apply_events(index_events(handle, true, 0, listed), cx);
            h.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("quiet-p").is_some());
        assert!(cx.debug_bounds("worktree-/quiet").is_none());
        let merge = WorktreeMergeRow {
            worktree: WorktreeRef {
                project: ProjectId("p".into()),
                path: "/quiet".into(),
            },
            ..running()
        };
        let row = Row::WorktreeMerge(merge);
        let ends = Op::Remove(row.key());
        let steps = [(Op::Upsert(Box::new(row)), true), (ends, false)];
        for (seq, (op, shows)) in (1..).zip(steps) {
            let msg = ServerMsg::Delta {
                sub: SubId(1),
                seq,
                ops: vec![op],
            };
            hub.update(cx, |h, cx| {
                h.apply_events(vec![chasm_client::Event::Topic { handle, msg }], cx)
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("worktree-/quiet").is_some(), shows);
            assert_eq!(cx.debug_bounds("quiet-p").is_none(), shows);
        }
    }

    #[gpui::test]
    fn workspace_shows_local_and_external_merges_until_they_end(cx: &mut TestAppContext) {
        use chasm_protocol::layout::WorkspaceSelection;
        use chasm_protocol::{Op, ServerMsg, SubId};
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |h, _| h.handle(&Topic::Index {}).unwrap());
        let worktree = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/1".into(),
        };
        let selection = Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(1),
            worktree: Some(worktree.clone()),
        });
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![selection]);
        hub.update(cx, |h, cx| {
            h.apply_events(index_events(handle, true, 0, rows(2, 0)), cx);
            h.apply_events(workspace, cx);
        });
        let delta = |seq, op, cx: &mut VisualTestContext| {
            let msg = ServerMsg::Delta {
                sub: SubId(1),
                seq,
                ops: vec![op],
            };
            hub.update(cx, |h, cx| {
                h.apply_events(vec![chasm_client::Event::Topic { handle, msg }], cx)
            });
            cx.run_until_parked();
        };
        let start = |id| {
            Op::Upsert(Box::new(Row::WorktreeMerge(WorktreeMergeRow {
                id,
                into: "release".into(),
                ..running()
            })))
        };
        let shown = |cx: &mut VisualTestContext| {
            assert_eq!(
                cx.debug_bounds("worktree-op-/w/1").is_some(),
                shell.read_with(cx, |s, cx| s.worktree_ops(cx).contains_key(&w1()))
            );
            shell.read_with(cx, |s, cx| {
                s.worktree_ops(cx).get(&w1()).map(|o| o.detail.clone())
            })
        };
        let external = chasm_client::new_action_id();
        delta(1, start(external), cx);
        assert_eq!(
            shown(cx).as_deref(),
            Some("Merging branch-001 into release")
        );
        shell.read_with(cx, |s, _| {
            assert!(s.merging.is_empty());
            assert!(!s.modal_open());
            assert_eq!(s.merge_blocked(), Some("It is being merged."));
        });
        delta(2, Op::Remove(Key::WorktreeMerge { id: external }), cx);
        assert_eq!(shown(cx), None);
        assert_eq!(shell.read_with(cx, |s, _| s.merge_blocked()), None);

        shell.update(cx, |s, cx| s.merge_worktree(cx));
        cx.run_until_parked();
        let local = shell.read_with(cx, |s, _| *s.merging.keys().next().unwrap());
        assert!(shown(cx).is_some());
        delta(3, start(local), cx);
        assert_eq!(
            shown(cx).as_deref(),
            Some("Merging branch-001 into release")
        );
        delta(4, Op::Remove(Key::WorktreeMerge { id: local }), cx);
        ack(&hub, local, done(), cx);
        assert_eq!(shown(cx), None);
    }

    /// The window on `/w/1`, with an agent there in `status`.
    fn beside_agent(
        status: chasm_protocol::SessionStatus,
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, Entity<SyncHub>, &mut VisualTestContext) {
        cx.update(crate::rebase_busy::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        let mut rows = shared_rows();
        let mut agent = crate::sidebar::model::tests::session(1, "/w/1", Some("p"), status);
        if let Row::Session(s) = &mut agent {
            s.worktree = Some(w1());
        }
        rows.push(agent);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        shell.update(cx, |s, _| s.worktree = Some(w1()));
        (shell, hub, cx)
    }

    /// The merges sent, each with whether it may rebase under an agent.
    fn merges(hub: &Entity<SyncHub>, cx: &mut VisualTestContext) -> Vec<(ActionId, bool)> {
        hub.read_with(cx, |h, _| {
            (h.acted().iter())
                .filter_map(|(id, a)| match a {
                    Action::MergeWorktree { rebase_busy, .. } => Some((*id, *rebase_busy)),
                    _ => None,
                })
                .collect()
        })
    }

    fn must_rebase(session: SessionId) -> ActResult {
        ActResult::Rejected {
            reason: Rejection::Busy {
                reason: BusyReason::Turn {},
                agent: Some(BusyAgent {
                    session,
                    checkout: "/w/1".into(),
                    rebase_onto: Some("develop".into()),
                }),
            },
        }
    }

    #[gpui::test]
    fn an_agent_at_work_blocks_a_rebase_and_a_removal_but_no_merge(cx: &mut TestAppContext) {
        let (shell, _, cx) = beside_agent(chasm_protocol::SessionStatus::Working {}, cx);
        let turn = Some("An agent in this worktree is running a turn.");
        shell.read_with(cx, |s, _| {
            assert_eq!(s.rebase_blocked(), turn);
            assert_eq!(s.merge_and_remove_blocked(), turn);
            assert_eq!(s.merge_blocked(), None);
        });
    }

    #[gpui::test]
    fn a_merge_that_must_rebase_under_an_agent_asks_first(cx: &mut TestAppContext) {
        let (shell, hub, cx) = beside_agent(chasm_protocol::SessionStatus::Working {}, cx);
        let agent = shell.read_with(cx, |s, _| s.model.agents().next().unwrap().id);
        shell.update(cx, |s, cx| s.merge_worktree(cx));
        let first = merges(&hub, cx);
        assert!(matches!(first[..], [(_, false)]));
        ack(&hub, first[0].0, must_rebase(agent), cx);
        assert!(shell.read_with(cx, |s, _| s.modal_open() && s.notice.is_none()));
        cx.simulate_keystrokes("escape");
        assert!(shell.read_with(cx, |s, _| !s.modal_open()));
        assert_eq!(merges(&hub, cx).len(), 1, "nothing goes ahead unasked");

        shell.update(cx, |s, cx| s.merge_worktree(cx));
        let second = merges(&hub, cx)[1];
        assert!(!second.1, "agreeing doesn't outlast its merge");
        ack(&hub, second.0, must_rebase(agent), cx);
        cx.simulate_keystrokes("enter");
        assert!(shell.read_with(cx, |s, _| !s.modal_open()));
        assert!(matches!(merges(&hub, cx)[..], [_, _, (_, true)]));
    }

    /// Asked for long ago, a merge doesn't take the keys to ask.
    #[gpui::test]
    fn a_merge_that_must_rebase_late_asks_from_the_banner(cx: &mut TestAppContext) {
        let (shell, hub, cx) = beside_agent(chasm_protocol::SessionStatus::Working {}, cx);
        let agent = shell.read_with(cx, |s, _| s.model.agents().next().unwrap().id);
        shell.update(cx, |s, cx| {
            s.merge_worktree(cx);
            for m in s.merging.values_mut() {
                m.asked -= ASK_AT_ONCE;
            }
        });
        let id = merges(&hub, cx)[0].0;
        ack(&hub, id, must_rebase(agent), cx);
        shell.read_with(cx, |s, _| {
            assert!(!s.modal_open());
            let text = s.notice.clone().unwrap().into_text();
            assert!(
                text.starts_with("Merging branch-001 now has to rebase it onto develop, but "),
                "{text}"
            );
        });
    }

    /// A merge of [`w1`] at work.
    fn running() -> WorktreeMergeRow {
        let state = MergeState::Running {
            started_ms: 1,
            rebased: false,
            checks_ms: None,
            hook: None,
            usual_ms: None,
        };
        crate::sidebar::merge::tests::merge(state).row
    }

    /// One that failed shows until its commits are in its target some other
    /// way; one that landed is counted on its target's line, and there
    /// alone once its worktree is removed or holds newer work.
    #[gpui::test]
    fn an_ended_merge_shows_while_there_is_something_to_say(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |h, _| h.handle(&Topic::Index {}).unwrap());
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |h, cx| h.apply_events(workspace, cx));
        let id = chasm_client::new_action_id();
        let mut seq = 0;
        let mut show_in = |state: MergeState,
                           commits: u64,
                           into: Option<&str>,
                           head: &str,
                           dirty: u64,
                           cx: &mut VisualTestContext| {
            let mut all = rows(2, 0);
            for row in &mut all {
                if let Row::Worktree(w) = row
                    && w.path == "/w/1"
                {
                    w.commits = commits;
                    w.diff = Some(Default::default());
                    w.uncommitted = Some(DiffStat {
                        files: dirty,
                        ..Default::default()
                    });
                    w.head = Some(head.into());
                }
            }
            let main = (all.iter())
                .find_map(|r| match r {
                    Row::Worktree(w) if w.main => w.branch.clone(),
                    _ => None,
                })
                .unwrap();
            for row in &mut all {
                if let Row::Worktree(w) = row
                    && !w.main
                {
                    w.base = Some(main.clone());
                }
            }
            let into = into.map_or(main, str::to_owned);
            all.push(Row::WorktreeMerge(WorktreeMergeRow {
                id,
                state,
                into,
                ..running()
            }));
            hub.update(cx, |h, cx| {
                h.apply_events(index_events(handle, seq == 0, seq, all), cx)
            });
            seq += 1;
            cx.run_until_parked();
            shell.update(cx, |s, cx| {
                s.worktree = Some(w1());
                let op = s.worktree_ops(cx).remove(&w1());
                let landed = crate::sidebar::merge::landed(&s.model);
                assert_eq!(s.merge_blocked(), None);
                (
                    op.and_then(|op| op.merge).is_some(),
                    landed.values().map(|c| c.branches.len()).sum::<usize>(),
                )
            })
        };
        let mut show =
            |state, commits, cx: &mut VisualTestContext| show_in(state, commits, None, "a", 0, cx);
        let failed = || {
            MergeState::Failed(chasm_protocol::MergeFailure {
                at_ms: 1,
                ran_ms: 1,
                turn_over: false,
                why: chasm_protocol::MergeFailed::Conflict { files: vec![] },
            })
        };
        let landed = |removed| MergeState::Landed {
            head: Some("a".into()),
            commits: Some(1),
            removed,
            until_ms: None,
        };
        assert_eq!(show(failed(), 1, cx), (true, 0));
        assert_eq!(show(failed(), 0, cx), (false, 0));
        assert_eq!(show(landed(false), 0, cx), (true, 1));
        assert_eq!(show(landed(true), 0, cx), (false, 1));
        // The base having its commits says nothing of another target.
        assert_eq!(show_in(failed(), 0, Some("release"), "a", 0, cx), (true, 0));
        // It was refused for what isn't committed.
        assert_eq!(show_in(failed(), 0, None, "a", 1, cx), (true, 0));
        assert_eq!(show_in(landed(false), 1, None, "b", 0, cx), (false, 1));
        assert_eq!(show_in(landed(false), 0, None, "a", 1, cx), (false, 1));
    }

    fn state(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<WorktreeOpState> {
        shell.read_with(cx, |s, cx| s.worktree_ops(cx).get(&w1()).map(|o| o.state))
    }

    #[gpui::test]
    fn removing_a_clean_worktree_never_shows_the_sheet(cx: &mut TestAppContext) {
        cx.update(crate::remove_worktree::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, shared_rows()), cx);
            hub.apply_events(workspace, cx);
        });
        let focused = cx.update(|window, cx| window.focused(cx));
        let no_sheet = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.debug_bounds("remove-sheet").is_none());
            shell.read_with(cx, |s, _| assert!(!s.modal_open()));
            assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
        };
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.worktree = Some(w1());
                s.run(Cmd::RemoveWorktree, window, cx);
            })
        });
        no_sheet(cx);
        assert_eq!(state(&shell, cx), Some(WorktreeOpState::Removing));
        // However long the check takes.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(5));
        no_sheet(cx);
        // Asked again meanwhile, it still doesn't show.
        cx.update(|window, cx| shell.update(cx, |s, cx| s.run(Cmd::RemoveWorktree, window, cx)));
        no_sheet(cx);
        answer_inspection(&hub, "clean", &[], cx);
        no_sheet(cx);
        let removal = hub.read_with(cx, |hub, _| {
            let removals: Vec<_> = (hub.acted().iter())
                .filter(
                    |(_, a)| matches!(a, Action::RemoveWorktree { token, .. } if token == "clean"),
                )
                .collect();
            assert_eq!(removals.len(), 1);
            removals[0].0
        });
        ack(&hub, removal, done(), cx);
        no_sheet(cx);
        shell.read_with(cx, |s, _| assert!(s.background_removals.is_empty()));
    }

    #[gpui::test]
    fn a_worktree_with_work_only_there_shows_the_sheet_once_checked(cx: &mut TestAppContext) {
        cx.update(crate::remove_worktree::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let workspace = crate::shell::tests::workspace_events(cx, 0, vec![]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, shared_rows()), cx);
            hub.apply_events(workspace, cx);
        });
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.worktree = Some(w1());
                s.run(Cmd::RemoveWorktree, window, cx);
            })
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, _| assert!(!s.modal_open()));
        answer_inspection(&hub, "dirty", &["notes.txt"], cx);
        shell.read_with(cx, |s, _| {
            assert!(s.modal_open());
            assert!(s.background_removals.is_empty());
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("remove-sheet").is_some());
        assert!(hub.read_with(cx, |hub, _| {
            hub.acted()
                .iter()
                .all(|(_, a)| !matches!(a, Action::RemoveWorktree { .. }))
        }));
        cx.simulate_keystrokes("enter");
        assert!(hub.read_with(cx, |hub, _| hub.acted().iter().any(
            |(_, a)| matches!(a, Action::RemoveWorktree { token, .. } if token == "dirty")
        )));
    }

    #[gpui::test]
    fn a_removal_runs_on_the_worktrees_line_and_ends_in_a_toast(cx: &mut TestAppContext) {
        let (shell, hub, removal, cx) = start(false, cx);
        assert!(hub.read_with(cx, |hub, _| {
            hub.acted()
                .iter()
                .any(|(id, a)| *id == removal && matches!(a, Action::RemoveWorktree { .. }))
        }));
        assert_eq!(state(&shell, cx), Some(WorktreeOpState::Removing));
        assert!(cx.debug_bounds("worktree-op-/w/1").is_some());
        ack(&hub, removal, done(), cx);
        assert_eq!(state(&shell, cx), None);
        shell.read_with(cx, |s, _| {
            assert!(s.background_removals.is_empty());
            assert!(s.toasts.toasts.iter().any(|t| t.text.contains("Removed")));
        });
    }

    #[gpui::test]
    fn a_failed_background_merge_keeps_the_worktree_and_can_be_retried(cx: &mut TestAppContext) {
        let (shell, hub, merge, cx) = start_merge(cx);
        open_details(cx);
        cx.simulate_keystrokes("escape");
        assert!(shell.read_with(cx, |s, _| !s.modal_open()));
        let failure = chasm_protocol::WorktreeFailure {
            stage: chasm_protocol::WorktreeStage::Check,
            message: "pre-merge hook exited with code 1".into(),
            exit_code: Some(1),
            output: "tests failed".into(),
            truncated: false,
        };
        ack(
            &hub,
            merge,
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            },
            cx,
        );
        assert!(shell.read_with(cx, |s, _| !s.modal_open()));
        assert_eq!(state(&shell, cx), Some(WorktreeOpState::MergeFailed));
        open_details(cx);
        cx.simulate_keystrokes("enter");
        hub.read_with(cx, |hub, _| {
            assert_eq!(
                hub.acted()
                    .iter()
                    .filter(|(_, a)| matches!(a, Action::MergeWorktree { .. }))
                    .count(),
                2
            );
            assert!(
                hub.acted()
                    .iter()
                    .all(|(_, a)| !matches!(a, Action::RemoveWorktree { .. }))
            );
        });
    }

    #[gpui::test]
    fn a_background_merge_finishes_without_closing_another_sheet(cx: &mut TestAppContext) {
        let (shell, hub, merge, cx) = start_merge(cx);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            let row = Row::WorktreeMerge(WorktreeMergeRow {
                id: merge,
                ..running()
            });
            hub.apply_events(index_events(handle, false, 1, vec![row]), cx);
        });
        cx.run_until_parked();
        let op = shell.read_with(cx, |s, cx| s.worktree_ops(cx).remove(&w1()).unwrap());
        assert!(op.sheet, "the removal shows its merge");
        assert!(cx.debug_bounds("worktree-op-/w/1").is_some());
        shell.update(cx, |s, cx| {
            s.pending_sheet = Some(PendingSheet::RecentlyRemoved(ProjectId("p".into())));
            cx.notify();
        });
        cx.run_until_parked();
        let showing = shell.read_with(cx, |s, _| s.sheet.as_ref().unwrap().0.entity_id());
        ack(&hub, merge, done(), cx);
        answer_inspection(&hub, "after", &[], cx);
        let removal = hub.read_with(cx, |hub, _| {
            hub.acted()
                .iter()
                .find_map(|(id, a)| match a {
                    Action::RemoveWorktree {
                        worktree,
                        token,
                        delete_branch: true,
                        ..
                    } if token == "after" => {
                        assert_eq!(worktree.project, ProjectId("p".into()));
                        assert_eq!(worktree.path, "/w/1");
                        Some(*id)
                    }
                    _ => None,
                })
                .expect("remove with the fresh inspection")
        });
        ack(&hub, removal, done(), cx);
        shell.read_with(cx, |s, _| {
            assert_eq!(s.sheet.as_ref().unwrap().0.entity_id(), showing);
            assert!(s.background_removals.is_empty());
            assert!(
                s.toasts
                    .toasts
                    .iter()
                    .any(|t| t.text.contains("Removed branch-001"))
            );
        });
    }

    #[gpui::test]
    fn new_work_after_a_background_merge_waits_for_review(cx: &mut TestAppContext) {
        let (shell, hub, merge, cx) = start_merge(cx);
        ack(&hub, merge, done(), cx);
        answer_inspection(&hub, "after", &["notes.txt"], cx);
        assert_eq!(state(&shell, cx), Some(WorktreeOpState::Review));
        let view = shell.read_with(cx, |s, _| {
            assert!(!s.modal_open());
            s.background_removals.values().next().unwrap().0.clone()
        });
        assert!(hub.read_with(cx, |hub, _| {
            hub.acted()
                .iter()
                .all(|(_, a)| !matches!(a, Action::RemoveWorktree { .. }))
        }));
        open_details(cx);
        assert_eq!(
            shell.read_with(cx, |s, _| s.sheet.as_ref().unwrap().0.entity_id()),
            view.entity_id()
        );
        cx.simulate_keystrokes("enter");
        assert!(hub.read_with(cx, |hub, _| hub.acted().iter().any(
            |(_, a)| matches!(a, Action::RemoveWorktree { token, .. } if token == "after")
        )));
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
