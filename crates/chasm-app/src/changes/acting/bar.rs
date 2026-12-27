//! The pull request and the push in the header, and what the base's row
//! offers: rebase, merge, its menu, and naming a branch for a detached
//! HEAD.

use chasm_editor::EditorEvent;
use chasm_protocol::{Checks, PrState, Review};
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use gpui::{Div, FontWeight, Stateful, Subscription};

use super::*;
use crate::changes::timeline::{bar_button, dirty, own_total};
use crate::chat::ui::spinner;
use crate::icons::{Icon, icon};

/// The key context around the name of a branch to create.
const BRANCH_CONTEXT: &str = "ChangesBranch";

actions!(changes, [CreateBranch, CancelBranch]);

pub(in crate::changes) fn bindings() -> [KeyBinding; 2] {
    let field = format!("{BRANCH_CONTEXT} > Editor");
    [
        KeyBinding::new("enter", CreateBranch, Some(field.as_str())),
        KeyBinding::new("escape", CancelBranch, Some(field.as_str())),
    ]
}

pub(super) struct Naming {
    editor: Entity<Editor>,
    _edits: Subscription,
}

/// What a push would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::changes) struct PushOffer {
    pub(in crate::changes) to: SeenRemote,
    pub(in crate::changes) commits: usize,
    pub(in crate::changes) replace: bool,
    pub(in crate::changes) blocked: Option<Blocked>,
    tip: String,
}

/// What the base's row has a button for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::changes) enum Toward {
    Rebase,
    Merge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BasePick {
    Rebase,
    Merge,
    MergeAndRemove,
    PullRequest,
    ChangeBase,
}

/// A 22px button: `primary` in the accent, and dimmed while `blocked`,
/// which its tooltip then says in place of `tip`.
pub(super) fn small_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    blocked: Option<&Blocked>,
    tip: String,
) -> Stateful<Div> {
    let enabled = blocked.is_none();
    let tip = blocked.map_or(tip, |b| b.tip.clone());
    div()
        .id(id)
        .relative()
        .flex_none()
        .h(style::height::H22)
        .px(style::space::S8)
        .flex()
        .items_center()
        .rounded(style::radius::R5)
        .border_1()
        .ty(style::ty::CAPTION)
        .whitespace_nowrap()
        .map(|d| match primary {
            true => d
                .border_color(style::accent())
                .bg(style::accent())
                .text_color(style::on_accent())
                .font_weight(FontWeight::SEMIBOLD)
                .when(enabled, |d| {
                    let lit = style::mix(style::strong(), 0.1, style::accent());
                    d.hover(|d| d.bg(lit).border_color(lit))
                }),
            false => d
                .border_color(style::edge())
                .bg(style::panel2())
                .text_color(style::text())
                .when(enabled, |d| {
                    d.hover(|d| d.bg(style::hover()).border_color(style::edge_hover()))
                }),
        })
        .map(|d| match enabled {
            true => d.cursor_pointer(),
            false => d.opacity(0.5),
        })
        .when(!tip.is_empty(), |d| {
            d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        })
        .child(label)
        .children(strips::control_target(id, enabled))
}

/// A pill of the header.
fn pill(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .h(style::height::H22)
        .px(style::space::S8)
        .ml(style::space::S4)
        .flex()
        .items_center()
        .gap(style::space::S5)
        .rounded(style::radius::R11)
        .border_1()
        .border_color(style::border())
        .ty(style::ty::CAPTION)
        .text_color(style::text2())
        .whitespace_nowrap()
}

/// A pull request in words: "Pull request #214: checks pass, 1 approval".
fn pr_says(pr: &PullRequest) -> String {
    let mut says = Vec::new();
    match pr.state {
        PrState::Open => {}
        PrState::Draft => says.push("draft".to_owned()),
        PrState::Merged => says.push("merged".to_owned()),
        PrState::Closed => says.push("closed".to_owned()),
    }
    if matches!(pr.state, PrState::Open | PrState::Draft) {
        says.extend(pr.checks.map(|checks| {
            match checks {
                Checks::Passing => "checks pass",
                Checks::Failing => "checks fail",
                Checks::Pending => "checks are running",
            }
            .to_owned()
        }));
        let approvals = (pr.reviewers.iter())
            .filter(|r| r.review == Review::Approved)
            .count();
        says.extend(match pr.review {
            Some(Review::ChangesRequested) => Some("changes requested".to_owned()),
            Some(Review::Required) if approvals == 0 => Some("review required".to_owned()),
            _ if approvals > 0 => Some(plural(approvals, "approval", "approvals")),
            Some(Review::Approved) => Some("approved".to_owned()),
            _ => None,
        });
    }
    match says.is_empty() {
        true => format!("Pull request #{}", pr.number),
        false => format!("Pull request #{}: {}", pr.number, says.join(", ")),
    }
}

/// The header's.
impl ChangesView {
    fn pr(&self) -> Option<&PullRequest> {
        self.acting.standing.pr.as_ref()
    }

    /// The pull request takes the room of what else the header has.
    pub(in crate::changes) fn has_pr(&self) -> bool {
        self.pr().is_some()
    }

    pub(in crate::changes) fn pr_pill(&self) -> Option<AnyElement> {
        let pr = self.pr()?;
        let (tip, url) = (pr_says(pr), pr.url.clone());
        let live = matches!(pr.state, PrState::Open | PrState::Draft);
        let checks = pr.checks.filter(|_| live);
        Some(
            pill("changes-pr")
                .children(strips::control_target("changes-pr", true))
                .cursor_pointer()
                .hover(|d| d.bg(style::hover()).border_color(style::edge()))
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                .on_click(move |_, _, cx| crate::dev_control::open_url(&url, cx))
                .child(icon(Icon::Pr, style::icon::I12).text_color(style::text2()))
                .child(format!("#{}", pr.number))
                .children(checks.map(crate::sidebar::checks_mark))
                .into_any_element(),
        )
    }

    /// What there is to push, none while a rebase is stopped or HEAD is on
    /// no branch.
    pub(in crate::changes) fn push_offer(&self) -> Option<PushOffer> {
        let history = self.timeline.history()?;
        let branch = history.branch.clone()?;
        if history.rebase.is_some() {
            return None;
        }
        let blocked = self.held_up();
        let Some(remote) = &history.remote else {
            let remote = self.acting.state.as_ref()?.first_remote.clone()?;
            let commits = history.base.as_ref().map_or(0, |_| own_total(history));
            return (commits > 0).then(|| PushOffer {
                tip: format!("Push {} to {remote}", plural(commits, "commit", "commits")),
                to: SeenRemote {
                    remote,
                    branch,
                    commit: None,
                },
                commits,
                replace: false,
                blocked,
            });
        };
        let to = SeenRemote {
            remote: remote.remote.clone(),
            branch: remote.branch.clone(),
            commit: Some(remote.commit.clone()),
        };
        let commits = remote.ahead as usize;
        if remote.rewritten {
            return Some(PushOffer {
                to,
                commits,
                replace: true,
                blocked,
                tip: "The pushed commits were rewritten. Pushing replaces them on the remote, \
                      unless someone else pushed since"
                    .into(),
            });
        }
        let open = (self.pr()).is_some_and(|p| matches!(p.state, PrState::Open | PrState::Draft));
        let place = match open {
            true => "the pull request",
            false => remote.remote.as_str(),
        };
        let behind = (remote.behind > 0).then(|| Blocked {
            short: "behind".into(),
            tip: format!(
                "{}/{} has {} this branch lacks",
                remote.remote,
                remote.branch,
                plural(remote.behind as usize, "commit", "commits")
            ),
        });
        (commits > 0).then(|| PushOffer {
            tip: format!("Push {} to {place}", plural(commits, "commit", "commits")),
            to,
            commits,
            replace: false,
            blocked: blocked.or(behind),
        })
    }

    pub(in crate::changes) fn push_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let offer = self.push_offer()?;
        let pushing = (self.worktree.as_ref())
            .and_then(|w| self.acting.doing.get(w))
            .is_some_and(|d| matches!(d, Doing::Push { .. }));
        let enabled = offer.blocked.is_none();
        let tip = match (&offer.blocked, pushing) {
            (_, true) => "Pushing".to_owned(),
            (Some(why), _) => why.tip.clone(),
            (None, _) => offer.tip,
        };
        Some(
            pill("changes-push")
                .children(strips::control_target("changes-push", enabled))
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                .map(|d| match enabled {
                    true => d
                        .cursor_pointer()
                        .hover(|d| d.bg(style::hover()).border_color(style::edge()))
                        .on_click(cx.listener(|this, _, _, cx| this.push_branch(cx))),
                    false => d.when(!pushing, |d| d.opacity(0.5)),
                })
                .when(pushing, |d| {
                    d.child(spinner(style::icon::I11, style::muted()))
                })
                .child(match offer.replace {
                    true => "Replace pushed".to_owned(),
                    false => format!("↑ {}", offer.commits),
                })
                .into_any_element(),
        )
    }
}

/// The base's row, and the row in place of the closed list.
impl ChangesView {
    /// What there is to do with the base next, and why not now.
    pub(in crate::changes) fn toward_base(&self) -> Option<(Toward, Option<Blocked>)> {
        let history = self.timeline.history()?;
        let base = history.base.as_ref()?;
        let own = own_total(history);
        if own == 0 || history.rebase.is_some() || history.branch.is_none() {
            return None;
        }
        let blocked = self.blocked();
        if base.new_total > 0 {
            return Some((Toward::Rebase, blocked));
        }
        Some((
            Toward::Merge,
            blocked.or_else(|| self.uncommitted_block(history)),
        ))
    }

    /// Why uncommitted changes, there or set aside, keep the branch from
    /// being merged.
    fn uncommitted_block(&self, history: &chasm_protocol::WorktreeHistory) -> Option<Blocked> {
        if history.uncommitted.is_none_or(|u| u.files > 0) {
            return Some(Blocked {
                short: "uncommitted changes".into(),
                tip: "Commit what is uncommitted first".into(),
            });
        }
        let aside = (self.acting.state.as_ref()).is_some_and(|s| !s.set_aside.is_empty());
        aside.then(|| Blocked {
            short: "changes set aside".into(),
            tip: "Put back the changes set aside first".into(),
        })
    }

    fn toward_tip(&self, toward: Toward) -> String {
        let Some((history, base)) =
            (self.timeline.history()).and_then(|h| Some((h, h.base.as_ref()?)))
        else {
            return String::new();
        };
        let commits = plural(own_total(history), "commit", "commits");
        let name = &base.name;
        match toward {
            Toward::Merge => format!("Runs the project's checks, then adds {commits} to {name}"),
            Toward::Rebase if base.conflicts_total > 0 => {
                format!(
                    "Stops at the conflict, for you or {} to resolve",
                    self.helper()
                )
            }
            Toward::Rebase => {
                let aside = match dirty(history) {
                    true => ". Uncommitted changes are set aside and put back",
                    false => "",
                };
                format!("Move {commits} onto {name}{aside}")
            }
        }
    }

    /// The agent comments go to, as a sentence names it.
    pub(super) fn helper(&self) -> &'static str {
        (self.recipient.as_ref().and_then(|r| r.harness))
            .map_or("the agent", crate::harness::short_name)
    }

    fn go_toward(&mut self, toward: Toward, cx: &mut Context<Self>) {
        let free = matches!(self.toward_base(), Some((t, None)) if t == toward);
        match toward {
            _ if !free => {}
            Toward::Rebase => self.rebase(cx),
            Toward::Merge => {
                if let Some(worktree) = self.worktree.clone() {
                    cx.emit(ChangesEvent::Merge(worktree));
                }
            }
        }
    }

    /// Whether what the base has gives way to what is under way.
    pub(in crate::changes) fn base_busy(&self) -> Option<AnyElement> {
        let what = self.under_way().filter(|_| {
            // The header says a push, and the files show a discard.
            let doing = (self.worktree.as_ref()).and_then(|w| self.acting.doing.get(w));
            !matches!(doing, Some(Doing::Push { .. } | Doing::Discard { .. }))
        })?;
        Some(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .overflow_hidden()
                .child(spinner(style::icon::I12, style::muted()))
                .child(what)
                .into_any_element(),
        )
    }

    /// The base has all there is, as it got the branch's commits.
    pub(in crate::changes) fn has_landed(&self) -> bool {
        self.acting.standing.landed
    }

    /// The base row's button and its `…`.
    pub(in crate::changes) fn base_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let button = (self.toward_base())
            .filter(|_| self.base_busy().is_none())
            .map(|(toward, blocked)| {
                let (id, label) = match toward {
                    Toward::Rebase => ("changes-rebase", "Rebase"),
                    Toward::Merge => ("changes-merge", "Merge"),
                };
                let primary = toward == Toward::Merge && blocked.is_none();
                small_button(
                    id,
                    label,
                    primary,
                    blocked.as_ref(),
                    self.toward_tip(toward),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.go_toward(toward, cx)
                }))
                .into_any_element()
            });
        button.into_iter().chain([self.base_more(cx)]).collect()
    }

    /// The Merge of the row in place of the closed list, or before it is
    /// ready the Commit, or what is under way there.
    pub(in crate::changes) fn closed_next(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(busy) = self.base_busy() {
            return Some(
                div()
                    .flex_none()
                    .px(style::space::S7)
                    .ty(style::ty::CAPTION)
                    .text_color(style::muted())
                    .whitespace_nowrap()
                    .child(busy)
                    .into_any_element(),
            );
        }
        if let Some(commit) = self.commit_button(cx) {
            return Some(commit.mr(style::space::S4).into_any_element());
        }
        let (Toward::Merge, None) = self.toward_base()? else {
            return None;
        };
        let tip = self.toward_tip(Toward::Merge);
        Some(
            small_button("changes-merge", "Merge", true, None, tip)
                .mr(style::space::S4)
                .on_click(cx.listener(|this, _, _, cx| this.go_toward(Toward::Merge, cx)))
                .into_any_element(),
        )
    }

    fn base_items(&self) -> Vec<MenuItem<BasePick>> {
        let Some((history, base)) =
            (self.timeline.history()).and_then(|h| Some((h, h.base.as_ref()?)))
        else {
            return Vec::new();
        };
        let name = &base.name;
        let own = own_total(history);
        // Why neither can be done at all, before what can't be done now.
        let never = match () {
            _ if history.rebase.is_some() => Some("rebasing"),
            _ if history.branch.is_none() => Some("detached"),
            _ if own == 0 => Some("no commits"),
            _ => None,
        }
        .map(str::to_owned);
        let why = |own: Option<&str>| {
            (never.clone())
                .or_else(|| self.blocked().map(|b| b.short))
                .or_else(|| own.map(str::to_owned))
        };
        let new = base.new_total > 0;
        let uncommitted = self.uncommitted_block(history).map(|b| b.short);
        let merge = why(uncommitted.as_deref().or(new.then_some("rebase first")));
        let item = |label: String, pick, why: Option<String>| {
            MenuItem::action(label, pick)
                .enabled(why.is_none())
                .when_some(why, MenuItem::detail)
        };
        let pr = match self.pr() {
            Some(pr) => item("Open pull request".into(), BasePick::PullRequest, None)
                .detail(format!("#{}", pr.number)),
            None => item(
                "Create pull request…".into(),
                BasePick::PullRequest,
                (never.clone()).or_else(|| self.blocked().map(|b| b.short)),
            ),
        };
        vec![
            item(
                format!("Rebase onto {name}"),
                BasePick::Rebase,
                why((!new).then_some("nothing new")),
            ),
            item(format!("Merge into {name}"), BasePick::Merge, merge.clone()),
            item(
                format!("Merge into {name} and remove…"),
                BasePick::MergeAndRemove,
                merge,
            ),
            MenuItem::separator(),
            pr,
            MenuItem::separator(),
            MenuItem::action("Change base…", BasePick::ChangeBase)
                .enabled(history.branch.is_some() && history.rebase.is_none()),
        ]
    }

    fn base_picked(&mut self, pick: BasePick, window: &mut Window, cx: &mut Context<Self>) {
        self.acting.menu_open = false;
        cx.notify();
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        match pick {
            BasePick::Rebase => self.go_toward(Toward::Rebase, cx),
            BasePick::Merge => self.go_toward(Toward::Merge, cx),
            BasePick::MergeAndRemove => cx.emit(ChangesEvent::MergeAndRemove(worktree)),
            BasePick::PullRequest => match self.pr() {
                Some(pr) => crate::dev_control::open_url(&pr.url.clone(), cx),
                None => cx.emit(ChangesEvent::CreatePullRequest(worktree)),
            },
            BasePick::ChangeBase => {
                cx.emit(ChangesEvent::ChangeBase(worktree, window.mouse_position()))
            }
        }
    }

    fn base_more(&self, cx: &mut Context<Self>) -> AnyElement {
        let owner = (cx.entity_id(), "changes-base-menu");
        let menu = self.acting.menu_open.then(|| {
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            anchored_menu(
                menu_panel(
                    &self.base_items(),
                    move |pick: BasePick, window, cx| {
                        this.update(cx, |this, cx| this.base_picked(pick, window, cx))
                            .ok();
                    },
                    move |_, cx| {
                        dismiss
                            .update(cx, |this, cx| {
                                this.acting.menu_open = false;
                                cx.notify();
                            })
                            .ok();
                    },
                )
                .owner(owner),
            )
            .id("changes-base-menu")
            .anchor(gpui::Anchor::TopLeft)
            .offset_y(style::r(4.))
        });
        div()
            .relative()
            .flex_none()
            // A press here isn't one on the row, which opens the base.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                bar_button("changes-base-more", Icon::More, style::icon::I13)
                    .size(style::height::H22)
                    .cursor_pointer()
                    .tinted()
                    .when(self.acting.menu_open, |d| d.bg(style::hover()))
                    .tooltip_beside(|_, cx| {
                        crate::tooltip::text("Merge, rebase and pull request", cx)
                    })
                    .on_menu_click(owner, {
                        let this = cx.entity().downgrade();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            this.update(cx, |this, cx| {
                                this.acting.menu_open = true;
                                cx.notify();
                            })
                            .ok();
                        }
                    }),
            )
            .children(menu)
            .into_any_element()
    }
}

/// A branch for a detached HEAD.
impl ChangesView {
    pub(in crate::changes) fn start_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| {
            let mut editor = chasm_ui::theme::editor(
                "",
                |_| {
                    let role = style::ty::LABEL.mono();
                    chasm_editor::EditorStyle {
                        font: gpui::font(role.family()),
                        ..chasm_ui::theme::Palette::current().inline_editor_style(role)
                    }
                },
                cx,
            );
            editor.set_placeholder("Branch name", cx);
            editor
        });
        let edits = cx.subscribe(&editor, |_, editor, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                editor.update(cx, |editor, cx| {
                    // No branch has a space in its name.
                    if editor.text().contains(char::is_whitespace) {
                        let at = editor.selected_range();
                        let name: String = (editor.text().chars())
                            .map(|c| if c.is_whitespace() { '-' } else { c })
                            .collect();
                        editor.set_text(&name, cx);
                        let end = at.end.min(name.len());
                        if name.is_char_boundary(end) {
                            editor.select_range(end..end, cx);
                        }
                    }
                });
                cx.notify();
            }
        });
        window.focus(&editor.read(cx).focus_handle(cx), cx);
        self.acting.naming = Some(Naming {
            editor,
            _edits: edits,
        });
        cx.notify();
    }

    pub(super) fn stop_naming(&mut self, cx: &mut Context<Self>) {
        if self.acting.naming.take().is_some() {
            cx.notify();
        }
    }

    pub(in crate::changes) fn branch_name(&self, cx: &App) -> Option<String> {
        let naming = self.acting.naming.as_ref()?;
        let name = naming.editor.read(cx).text().trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    pub(in crate::changes) fn create_branch(&mut self, cx: &mut Context<Self>) {
        let head = self.timeline.history().and_then(|h| h.head.clone());
        if let (Some(name), Some(head), None) = (self.branch_name(cx), head, self.blocked()) {
            self.act(GitAct::CreateBranch { name, head }, Doing::Branch, cx);
        }
    }

    /// What the detached HEAD's row has in place of a base: `says`, and
    /// the way to a branch.
    pub(in crate::changes) fn branch_maker(
        &self,
        says: AnyElement,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let blocked = self.blocked();
        let Some(naming) = &self.acting.naming else {
            let button = small_button(
                "changes-create-branch",
                "Create branch…",
                false,
                blocked.as_ref(),
                String::new(),
            )
            .when(blocked.is_none(), |d| {
                d.on_click(cx.listener(|this, _, window, cx| this.start_naming(window, cx)))
            });
            return vec![says, button.into_any_element()];
        };
        let ready = blocked.is_none() && self.branch_name(cx).is_some();
        let unnamed = Blocked {
            short: String::new(),
            tip: "Name the branch first".into(),
        };
        let why = blocked.unwrap_or(unnamed);
        vec![
            div()
                .key_context(BRANCH_CONTEXT)
                .on_action(cx.listener(|this, _: &CreateBranch, _, cx| this.create_branch(cx)))
                .on_action(cx.listener(|this, _: &CancelBranch, window, cx| {
                    window.focus(&this.focus, cx);
                    this.stop_naming(cx)
                }))
                .relative()
                .flex_1()
                .min_w_0()
                .h(style::height::H24)
                .px(style::space::S8)
                .flex()
                .items_center()
                .rounded(style::radius::R5)
                .border_1()
                .border_color(style::accent())
                .bg(style::panel2())
                .child(div().flex_1().min_w_0().child(naming.editor.clone()))
                .children(crate::dev_control::maybe_target(|| "changes-branch-name"))
                .into_any_element(),
            small_button(
                "changes-branch-create",
                "Create",
                true,
                (!ready).then_some(&why),
                String::new(),
            )
            .when(ready, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.create_branch(cx)))
            })
            .into_any_element(),
        ]
    }
}
