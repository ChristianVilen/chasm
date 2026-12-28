//! The worktree a run worked in, on its page: the changes that wait there,
//! with merging and removing them, and what came of it after.

use chasm_protocol::{
    AutomationLeft, AutomationRunRow, ChangeScope, FetchBody, FetchReq, MergeState, ProjectId,
    RemovalReason, WorktreeRef,
};
use gpui::{
    ClickEvent, Context, Div, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};

use super::Shell;
use crate::chat::ui;
use crate::fmt::plural;
use crate::hosts::Hosted;
use crate::icons::{Icon, icon};
use crate::sidebar::automations as words;
use crate::sidebar::model::WorktreeGroup;
use crate::sidebar::{self, WorktreeOp, op_text};
use crate::style::{self, Typed as _};
use crate::workspace::{RunKey, Selection};

/// The removed worktree of the run on screen.
pub(super) struct Removed {
    project: ProjectId,
    path: String,
    /// What it can be restored from, once chasmd told.
    snapshot: Option<String>,
    /// chasmd couldn't tell: it is asked again after the next change.
    pub(super) unknown: bool,
    restoring: bool,
}

/// Whether `run`'s worktree went with what was in it, rather than merged or
/// unchanged.
fn thrown_away(run: &AutomationRunRow) -> bool {
    run.outcome.is_some() && !run.merged && (run.left.is_some() || run.removed)
}

/// What came of the worktree of `run`, which is over, where nothing in it
/// waits. It is `restorable` if it can be restored.
fn fate(run: &AutomationRunRow, gone: bool, restorable: bool) -> &'static str {
    match (&run.left, gone) {
        _ if run.merged => "Merged",
        (Some(_), true) => "Removed",
        (Some(_), false) => "No changes left",
        (None, true) if run.removed || restorable => "Removed by you",
        (None, true) => "No changes, so its worktree was removed",
        (None, false) => "No changes",
    }
}

/// How many commits and uncommitted files a worktree has.
fn counts(commits: usize, files: usize) -> String {
    let counts = [
        (commits > 0).then(|| plural(commits, "commit", "commits")),
        (files > 0).then(|| format!("{} not committed", plural(files, "file", "files"))),
    ];
    counts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

/// What `run` left, where its worktree's line can't count it.
fn left(run: &AutomationRunRow) -> Option<String> {
    Some(match run.left.as_ref()? {
        AutomationLeft::Changes { files, commits } => counts(*commits as usize, *files as usize),
        AutomationLeft::Unknown { reason } => format!("Couldn't tell what it changed: {reason}"),
    })
}

impl Shell {
    /// The run whose worktree is or was `worktree`.
    pub(super) fn run_at(&self, worktree: &WorktreeRef) -> Option<RunKey> {
        let runs = (self.all.automations.iter()).flat_map(words::runs);
        let of_row = (runs.chain(&self.automations.list.loaded))
            .find(|run| run.worktree.as_ref() == Some(&worktree.path))
            .and_then(|run| RunKey::of(&run.id));
        // A row has only its last runs.
        of_row.or_else(|| {
            (self.all.agents().chain(&self.all.unlisted))
                .filter(|a| a.worktree.as_ref() == Some(worktree))
                .find_map(|a| Some(a.run_of?.1))
        })
    }

    /// Whether the page of the run whose worktree is or was `worktree` is in
    /// view: its line says what became of that.
    pub(super) fn tells_of(&self, worktree: &WorktreeRef) -> bool {
        let Some(Selection::Automation { run: Some(run), .. }) = self.loose else {
            return false;
        };
        self.active_host
            && !self.page_open()
            && !self.edits_page()
            && self.run_at(worktree) == Some(run)
    }

    /// Asks chasmd whether the worktree of the run on screen, if it was
    /// removed, can be restored.
    pub(super) fn sync_removed(&mut self, cx: &mut Context<Self>) {
        let gone = (|| {
            let Some(Selection::Automation { id, run }) = self.loose else {
                return None;
            };
            let run = self.run_row(id, run?)?;
            let gone = run.outcome.is_some() && words::tree_gone(run, &self.model);
            let path = run.worktree.clone().filter(|_| gone)?;
            let of_chat = (run.session).and_then(|s| self.all.agent(s)?.project.clone());
            let project = of_chat.or_else(|| Some(self.model.automation(id)?.project.clone()))?;
            Some((project, path, thrown_away(run)))
        })();
        let Some((project, path, thrown_away)) = gone else {
            self.automations.removed = None;
            return;
        };
        let asked = (self.automations.removed.as_ref()).is_some_and(|r| r.path == path);
        if asked || !self.hub.read(cx).state().connected() {
            return;
        }
        self.automations.removed = Some(Removed {
            project: project.clone(),
            path: path.clone(),
            snapshot: None,
            unknown: false,
            restoring: false,
        });
        let what = FetchReq::RemovedWorktrees {
            project,
            landed: false,
        };
        let this = cx.weak_entity();
        self.hub.clone().update(cx, |hub, _| {
            hub.fetch_then(what, this, move |shell: &mut Self, _, body, cx| {
                let removed = shell.automations.removed.as_mut();
                let Some(removed) = removed.filter(|r| r.path == path) else {
                    return;
                };
                match body {
                    // The newest is first. What the user removed after a
                    // reply can come back too, but not what chasm cleared.
                    Ok(FetchBody::RemovedWorktrees { snapshots, .. }) => {
                        removed.snapshot = (snapshots.into_iter())
                            .find(|s| s.path == path)
                            .filter(|s| thrown_away || s.reason == Some(RemovalReason::Manual))
                            .map(|s| s.snapshot);
                    }
                    _ => removed.unknown = true,
                }
                cx.notify();
            });
        });
    }

    /// Restores the removed worktree of `run`, if it can be.
    fn run_restore(
        &self,
        run: &AutomationRunRow,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let removed = (self.automations.removed.as_ref())
            .filter(|r| Some(&r.path) == run.worktree.as_ref() && r.snapshot.is_some())?;
        let label = match removed.restoring {
            true => "Restoring…",
            false => "Restore",
        };
        let name = run.branch.clone().unwrap_or_else(|| removed.path.clone());
        let enabled = !removed.restoring && self.hub.read(cx).state().connected();
        let button = ui::small_button("automation-restore", label, ui::Tone::Secondary, enabled);
        Some(button.when(enabled, |b| {
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let Some(removed) = &mut this.automations.removed else {
                    return;
                };
                removed.restoring = true;
                if let Some(snapshot) = removed.snapshot.clone() {
                    let project = removed.project.clone();
                    this.restore_removed(project, snapshot, name.clone(), cx);
                }
                cx.notify();
            }))
        }))
    }

    /// The line of `run`'s worktree, once the run is over.
    pub(super) fn run_tree(
        &self,
        run: &AutomationRunRow,
        now: i64,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let path = run.worktree.as_deref()?;
        run.outcome.as_ref()?;
        let waits = run.waits && run.left.is_some();
        // What it left is still looked for.
        if run.waits && !waits {
            return None;
        }
        let gone = words::tree_gone(run, &self.model);
        let back = run.back || run.gone && !gone;
        let there = words::tree(&self.model, path);
        let has_work = |group: &WorktreeGroup| {
            group.commits > 0 || group.uncommitted.is_some_and(|d| d != Default::default())
        };
        let ops = self.worktree_ops(cx);
        let op = there.as_ref().and_then(|(worktree, _)| ops.get(worktree));
        // chasmd is yet to look at what the merge left.
        let landed = (op.and_then(|op| op.merge.as_ref()))
            .is_some_and(|merge| matches!(merge.row.state, MergeState::Landed { .. }));
        let acts = there
            .as_ref()
            .filter(|(_, group)| !landed && (waits || back && has_work(group)));
        let branch = there
            .as_ref()
            .map(|(_, group)| group.label.as_str())
            .or(run.branch.as_deref())
            // One without changes went with its branch.
            .filter(|_| run.left.is_some() || !gone);
        let restore = gone.then(|| self.run_restore(run, cx)).flatten();
        let text = match acts {
            _ if landed => "Merged".to_owned(),
            _ if waits => left(run).unwrap_or_default(),
            // What a reply did there since.
            Some((_, group)) => counts(
                group.commits as usize,
                group.uncommitted.map_or(0, |d| d.files as usize),
            ),
            None => fate(run, gone, restore.is_some()).to_owned(),
        };
        let pr = (there.as_ref())
            .and_then(|(worktree, group)| Some((group.pr.as_ref()?, worktree.clone())));
        let line = div()
            .debug_selector(|| "automation-tree".into())
            .relative()
            .children(crate::dev_control::maybe_target(|| "automation-tree"))
            .min_h(style::height::H26)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(style::space::S10)
            .gap_y(style::space::S10)
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(icon(Icon::Branch, style::icon::I14).text_color(style::faint()))
            .children(branch.map(|name| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(if acts.is_some() {
                        style::text()
                    } else {
                        style::muted()
                    })
                    .child(SharedString::from(name.to_owned()))
                    .beside(style::ty::CAPTION.mono(), style::ty::LABEL)
            }))
            .children(pr.map(|(pr, value)| {
                let host = self.host.id().clone();
                sidebar::pr_badge("automation-pr", pr, false, Hosted { host, value })
            }))
            .child(div().min_w_0().child(SharedString::from(text)))
            .children(acts.and_then(|(worktree, group)| self.run_lines(worktree, group, cx)))
            .child(div().flex_1())
            .children(restore)
            .children(
                acts.and_then(|(worktree, group)| self.run_tree_acts(worktree, group, op, now, cx)),
            );
        Some(line)
    }

    /// The lines changed in `worktree`, as its own line has them: a click
    /// opens the changes.
    fn run_lines(
        &self,
        worktree: &WorktreeRef,
        group: &WorktreeGroup,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let (this, worktree) = (cx.weak_entity(), worktree.clone());
        sidebar::stats::header(group, move |scope: ChangeScope, window, cx| {
            let _ = this.update(cx, |this, cx| {
                this.open_changes_at(worktree.clone(), scope, window, cx);
            });
        })
    }

    /// Merging and removing `worktree`, or how far that is.
    fn run_tree_acts(
        &self,
        worktree: &WorktreeRef,
        group: &WorktreeGroup,
        op: Option<&WorktreeOp>,
        now: i64,
        cx: &Context<Self>,
    ) -> Option<Div> {
        // Nothing can be done there while its server is away.
        if self.automations_offline(cx).is_some_and(|o| o.server) {
            return None;
        }
        let busy = op.is_some_and(|op| match &op.merge {
            Some(merge) => merge.row.active(),
            None => op.state.running(),
        });
        let online = self.hub.read(cx).state().connected();
        let button = |id: &'static str, label: String| {
            ui::small_button(id, label, ui::Tone::Secondary, online)
        };
        let row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .children(op.map(|op| {
                let (text, color) = op_text(op, now);
                div()
                    .debug_selector(|| "automation-tree-op".into())
                    .text_color(color)
                    .child(SharedString::from(text))
            }));
        if busy {
            return Some(row);
        }
        let base = group.base.as_deref().unwrap_or("its base");
        let (merge, remove) = (worktree.clone(), worktree.clone());
        // The changes beside it have a Merge of their own.
        let merges_beside = (self.shown_changes()).is_some_and(|v| v.read(cx).merges(worktree));
        let row = row.when(!group.detached && !merges_beside, |row| {
            row.child(
                button("automation-merge", format!("Merge into {base}")).when(online, |b| {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.merge_worktree_in(merge.clone(), cx);
                    }))
                }),
            )
        });
        Some(row.child(
            button("automation-remove", "Remove…".to_owned()).when(online, |b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.ask_remove_worktree(remove.clone(), cx);
                }))
            }),
        ))
    }
}
