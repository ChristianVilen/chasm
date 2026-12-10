//! Where a blank session's agent runs, besides where it is: in a new
//! worktree, whose branch and base are two fields in the composer's head.
//! ⌘N turns them on and off; sending then creates the worktree with the
//! draft as its agent's first prompt, and the new agent's chat takes over
//! while the setup goes on in it. A branch left empty is named from the
//! prompt by chasmd, so nothing is named while typing.

use chasm_client::View;
use chasm_editor::{Editor, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{ActResult, Action, Created, Key, Rejection, Row, WorktreeOpRow};
use chasm_ui::menu::{MenuItem, menu_panel};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, KeyBinding, SharedString, Window, actions,
    anchored, deferred, div, prelude::*, px,
};

use super::facts::Place;
use super::ui::text_button;
use super::{ChatView, Mode};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

actions!(launch, [LaunchDone]);

/// The key context of the branch and base fields.
const CONTEXT: &str = "LaunchField";

/// Binds the fields' keys, over the editor's own: call after
/// [`chasm_editor::init`].
pub fn init(cx: &mut App) {
    let field = format!("{CONTEXT} > Editor");
    for ctx in [Some(CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("enter", LaunchDone, ctx),
            KeyBinding::new("escape", LaunchDone, ctx),
        ]);
    }
}

/// The chat made the worktree's agent: its host shows it.
pub struct WorktreeStarted(pub SessionId);

impl EventEmitter<WorktreeStarted> for ChatView {}

/// The user asked to start on a pull request's branch: its host shows
/// the pull requests.
pub struct PullRequestsRequested;

impl EventEmitter<PullRequestsRequested> for ChatView {}

/// What the chat keeps of where its blank session starts.
#[derive(Default)]
pub(super) struct Launch {
    new: Option<NewWorktree>,
    /// Its prompt went with the worktree: the session closes once its
    /// draft is saved empty.
    closing: bool,
}

struct NewWorktree {
    branch: Entity<Editor>,
    base: Entity<Editor>,
    /// The create on its way, and so the operation it runs as.
    op: Option<ActionId>,
    error: Option<String>,
    /// The menu of branches to start from is open.
    menu: bool,
}

fn field_style() -> EditorStyle {
    EditorStyle {
        font_size: style::ty::CODE.design_size(),
        line_height: style::ty::CODE.design_line(),
        ..super::find::query_style()
    }
}

impl ChatView {
    /// Turns starting in a new worktree on or off. `false` when the
    /// session isn't a blank one in a git project, where the host opens a
    /// blank session first.
    pub fn toggle_new_worktree(&mut self, cx: &mut Context<Self>) -> bool {
        let git = self.blank_facts(cx).is_some_and(|f| {
            f.project.is_some() && matches!(f.place, Some(Place::Main | Place::Worktree))
        });
        if !git || self.mode != Mode::Active {
            return false;
        }
        match &self.launch.new {
            // It is on its way.
            Some(new) if new.op.is_some() => {}
            Some(_) => self.launch.new = None,
            None => {
                let field = |cx: &mut Context<Self>| {
                    let editor = cx.new(|cx| chasm_ui::theme::editor("", |_| field_style(), cx));
                    // Each one's placeholder shows while it is empty.
                    cx.observe(&editor, |this, _, cx| {
                        if let Some(new) = &mut this.launch.new {
                            new.error = None;
                        }
                        cx.notify()
                    })
                    .detach();
                    editor
                };
                let (branch, base) = (field(cx), field(cx));
                self.launch.new = Some(NewWorktree {
                    branch,
                    base,
                    op: None,
                    error: None,
                    menu: false,
                });
            }
        }
        cx.notify();
        true
    }

    /// Whether the composer's send starts a new worktree.
    pub(super) fn starts_worktree(&self) -> bool {
        self.launch.new.is_some()
    }

    fn launch_done(&mut self, _: &LaunchDone, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_composer(window, cx);
    }

    /// Creates the worktree with the draft as its agent's first prompt.
    /// Whether it did: not while one is being made, nor on a name chasmd
    /// would refuse.
    pub(super) fn start_worktree(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(new) = &self.launch.new else {
            return false;
        };
        let (Some(facts), true) = (&self.facts, new.op.is_none()) else {
            return true;
        };
        let (Some(project), harness) = (facts.project.clone(), facts.harness) else {
            return true;
        };
        let name = new.branch.read(cx).text().trim().to_owned();
        let base = new.base.read(cx).text().trim().to_owned();
        let prompt = self.draft_text(cx).trim().to_owned();
        let error = if prompt.is_empty() {
            Some("Write a prompt to start with.")
        } else if name.chars().any(char::is_whitespace) {
            Some("A branch name has no spaces.")
        } else if base.chars().any(char::is_whitespace) {
            Some("A base branch has no spaces.")
        } else if !self.hub.read(cx).state().can_act() {
            Some("chasmd isn't connected.")
        } else {
            None
        };
        if let Some(error) = error {
            if let Some(new) = &mut self.launch.new {
                new.error = Some(error.into());
            }
            cx.notify();
            return true;
        }
        let action = Action::CreateWorktree {
            project,
            name,
            base: (!base.is_empty()).then_some(base),
            pr: None,
            prompt: Some(prompt),
            agent: true,
            harness,
            from: None,
            model: None,
            effort: None,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        if let Some(new) = &mut self.launch.new {
            new.op = Some(id);
            new.error = None;
        }
        cx.notify();
        true
    }

    /// The operation's row, once the index has it.
    fn launch_op(&self, id: ActionId, cx: &App) -> Option<WorktreeOpRow> {
        match self.hub.read(cx).view(&self.index.lease) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id }) {
                Some(Row::WorktreeOp(row)) => Some((**row).clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Hands over to the agent's chat once the operation made its session:
    /// this blank one, its prompt now the agent's, goes.
    pub(super) fn launch_progress(&mut self, cx: &mut Context<Self>) {
        let Some(op) = self.launch.new.as_ref().and_then(|n| n.op) else {
            return;
        };
        if let Some(session) = self.launch_op(op, cx).and_then(|r| r.session) {
            self.launched(session, cx);
        }
    }

    pub(super) fn launch_acked(&mut self, acked: &crate::sync::Acked, cx: &mut Context<Self>) {
        let Some(op) = self.launch.new.as_ref().and_then(|n| n.op) else {
            return;
        };
        if acked.id != op {
            return;
        }
        if let Some(session) = self.launch_op(op, cx).and_then(|r| r.session) {
            return self.launched(session, cx);
        }
        let failed = |this: &mut Self, why: String, cx: &mut Context<Self>| {
            if let Some(new) = &mut this.launch.new {
                new.op = None;
                new.error = Some(why);
            }
            cx.notify();
        };
        match &acked.result {
            ActResult::Done {
                created:
                    Some(Created::Worktree {
                        session: Some(session),
                        ..
                    }),
                ..
            } => self.launched(*session, cx),
            // A worktree had the branch already, and no agent started.
            ActResult::Done { .. } => {
                failed(self, "That branch has a worktree already.".into(), cx)
            }
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => failed(self, failure.message.clone(), cx),
            ActResult::Rejected { reason } => {
                failed(self, crate::actions::draft::describe(reason), cx)
            }
        }
    }

    fn launched(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.launch.new = None;
        // Its prompt went with the worktree; the blank session closes.
        let own = self.session;
        self.actions.update(cx, |a, cx| a.edited(own, "", cx));
        // It settles, and so is discarded, once chasmd has the empty draft.
        self.launch.closing = true;
        self.launch_settle(cx);
        cx.emit(WorktreeStarted(session));
        cx.notify();
    }

    /// Closes the blank session whose prompt went with the new worktree,
    /// once its emptied draft reached chasmd: with one still there, the
    /// session would be archived instead of discarded.
    pub(super) fn launch_settle(&mut self, cx: &mut Context<Self>) {
        if !self.launch.closing {
            return;
        }
        let own = self.session;
        let saved = self
            .actions
            .read(cx)
            .draft(own)
            .is_none_or(|d| d.is_blank() && !d.unsaved());
        if saved {
            self.launch.closing = false;
            self.hub
                .update(cx, |hub, _| hub.act(Action::Settle { session: own }));
        }
    }

    /// The composer head's place for a new worktree: the project, the
    /// branch and what it starts from, or the step the create is at.
    pub(super) fn new_worktree_location(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let new = self.launch.new.as_ref()?;
        let facts = self.facts.as_ref()?;
        let project = facts.project_name.clone().unwrap_or_default();
        let can_act = self.hub.read(cx).state().can_act();
        let prefix = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .text_color(style::text())
            .child(
                icon(Icon::Plus, style::icon::I12)
                    .flex_none()
                    .text_color(style::accent()),
            )
            .child(project)
            .child(div().text_color(style::faint()).child("›"));
        let body = if let Some(op) = new.op {
            let step = self.launch_op(op, cx).map_or_else(
                || "Creating the worktree…".to_owned(),
                |row| match row.steps.get(row.step as usize) {
                    Some(label) => {
                        format!("{label} · step {} of {}", row.step + 1, row.steps.len())
                    }
                    None => "Starting the agent…".to_owned(),
                },
            );
            div()
                .min_w_0()
                .truncate()
                .text_color(style::muted())
                .child(SharedString::from(step))
                .into_any_element()
        } else {
            let field = |editor: &Entity<Editor>, width: f32, placeholder: SharedString| {
                let empty = editor.read(cx).text().is_empty();
                div()
                    .relative()
                    .flex_1()
                    .min_w(style::r(48.))
                    .max_w(style::r(width))
                    .h(style::r(24.))
                    .px(style::space::S8)
                    .flex()
                    .items_center()
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::border())
                    .bg(style::bg())
                    .hover(|s| s.border_color(style::edge()))
                    .child(div().flex_1().min_w_0().child(editor.clone()))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(style::space::S8)
                                .ty(style::ty::CODE)
                                .text_color(style::faint())
                                .child(placeholder),
                        )
                    })
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .key_context(CONTEXT)
                .on_action(cx.listener(Self::launch_done))
                .child(field(&new.branch, 200., "named on send".into()))
                .child(div().flex_none().text_color(style::faint()).child("from"))
                .child(field(
                    &new.base,
                    88.,
                    facts
                        .branches
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "main".into())
                        .into(),
                ))
                .child(
                    div()
                        .id("launch-base-chevron")
                        .relative()
                        .flex_none()
                        .size(style::r(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(style::radius::R5)
                        .text_color(style::muted())
                        .cursor_pointer()
                        .hover(|s| s.bg(style::hover()))
                        .child(icon(Icon::ChevronDown, style::icon::I10).text_color(style::muted()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(new) = &mut this.launch.new {
                                new.menu = !new.menu;
                            }
                            cx.notify();
                        }))
                        .when(new.menu, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .children(self.base_menu(new, cx)),
                            )
                        }),
                )
                .child(
                    text_button("launch-pull", "From PR…", can_act).when(can_act, |b| {
                        b.on_click(cx.listener(|_, _, _, cx| cx.emit(PullRequestsRequested)))
                    }),
                )
                .into_any_element()
        };
        Some(
            div()
                .flex_1()
                .min_w(style::r(400.))
                .flex()
                .items_center()
                .justify_end()
                .gap(style::space::S6)
                .child(prefix)
                .child(body)
                .into_any_element(),
        )
    }

    /// The branches a new worktree can start from, as a menu under the
    /// base field.
    fn base_menu(&self, new: &NewWorktree, cx: &Context<Self>) -> Option<AnyElement> {
        let facts = self.facts.as_ref()?;
        let now = new.base.read(cx).text().trim().to_owned();
        let items: Vec<MenuItem<String>> = std::iter::once(MenuItem {
            label: "Start from".into(),
            checked: false,
            enabled: false,
            action: None,
            detail: None,
            heading: true,
            icon: None,
            icon_color: None,
            subtitle: None,
            danger: false,
        })
        .chain(facts.branches.iter().map(|b| MenuItem {
            label: b.clone().into(),
            checked: *b == now || (now.is_empty() && Some(b) == facts.branches.first()),
            enabled: true,
            action: Some(b.clone()),
            detail: None,
            heading: false,
            icon: None,
            icon_color: None,
            subtitle: None,
            danger: false,
        }))
        .collect();
        let (this, dismiss, owner) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity_id(),
        );
        Some(
            deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomRight)
                    .offset(gpui::point(
                        px(0.),
                        -style::r(4.).to_pixels(chasm_ui::theme::rem(cx)),
                    ))
                    .snap_to_window_with_margin(chasm_ui::menu::WINDOW_MARGIN)
                    .child(
                        div().id("launch-base-menu").child(
                            menu_panel(
                                &chasm_ui::theme::Palette::dark(),
                                &items,
                                move |branch: String, _, cx| {
                                    this.update(cx, |this, cx| this.pick_base(&branch, cx)).ok();
                                },
                                move |_, cx| {
                                    dismiss
                                        .update(cx, |this, cx| {
                                            if let Some(new) = &mut this.launch.new {
                                                new.menu = false;
                                            }
                                            cx.notify();
                                        })
                                        .ok();
                                },
                            )
                            .owner((owner, "launch-base-menu"))
                            .described(96.),
                        ),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn pick_base(&mut self, branch: &str, cx: &mut Context<Self>) {
        let Some(new) = &mut self.launch.new else {
            return;
        };
        new.menu = false;
        let base = new.base.clone();
        // The default branch is what an empty field means.
        let main = self
            .facts
            .as_ref()
            .and_then(|f| f.branches.first().cloned());
        let text = if main.as_deref() == Some(branch) {
            ""
        } else {
            branch
        };
        base.update(cx, |e, cx| e.set_text(text, cx));
        cx.notify();
    }

    /// Why the new worktree can't start, under the composer's head.
    pub(super) fn new_worktree_error(&self) -> Option<AnyElement> {
        let why = self.launch.new.as_ref()?.error.clone()?;
        Some(
            div()
                .px(style::space::S14)
                .py(style::space::S6)
                .border_b_1()
                .border_color(style::border())
                .ty(style::ty::CAPTION)
                .text_color(style::text2())
                .bg(style::mix(style::wait(), 0.07, style::panel()))
                .child(SharedString::from(why))
                .into_any_element(),
        )
    }
}
