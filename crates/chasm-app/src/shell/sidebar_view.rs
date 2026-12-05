//! The sidebar as a view of its own, so a frame that changes nothing in it
//! reuses its last layout and paint instead of building every row again.
//!
//! GPUI redraws a cached view only when it is notified. Its own hover and
//! scroll notify it; what it shows of the [`Shell`] is compared as
//! [`SidebarInputs`] whenever the shell is notified, and the shell draws
//! it uncached in a frame whose render changed those inputs.

use std::collections::HashSet;
use std::time::Duration;

use chasm_client::View;
use chasm_model::{SessionId, TerminalId};
use chasm_protocol::WorktreeRef;
use gpui::{
    AnyElement, App, Context, Entity, EntityId, IntoElement, Render, StyleRefinement, Subscription,
    WeakEntity, Window, div, prelude::*, px, relative,
};

use super::Shell;
use crate::actions::Actions;
use crate::actions::focus::UndoOffer;
use crate::icons::{Spinners, forget_spin_scope, spin_scope};
use crate::sidebar::focus::{FocusModel, Presentation};
use crate::sidebar::folds::Folds;
use crate::sidebar::menu::MenuCtx;
use crate::sidebar::peek::{self, HoverPeek};
use crate::sidebar::{self, Mark};
use crate::workspace::Selection;

/// How often the sidebar redraws while nothing else changes it, so its
/// minute-grained times ("5m", "in 2h") stay current.
const CLOCK: Duration = Duration::from_secs(30);

/// What the sidebar shows of the shell besides its own hover and scroll.
/// Equal inputs draw the same sidebar.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SidebarInputs {
    /// Counts the `Index` and `Workspace` views the shell took in.
    pub rev: u64,
    pub folds: Folds,
    pub loaded: bool,
    pub selected: Option<Selection>,
    pub worktree: Option<WorktreeRef>,
    pub can_act: bool,
    /// The shells' marks other than none.
    pub marks: Vec<(TerminalId, Mark)>,
    pub actions: SidebarActions,
    /// The session whose hover card shows.
    pub peek: Option<SessionId>,
    /// Whether an overlay covers the window, which takes the pointer's
    /// hover from the sidebar's rows.
    pub covered: bool,
    /// Whether the window is fullscreen, which moves the top row into the
    /// traffic lights' place.
    pub fullscreen: bool,
}

/// What the sidebar shows of [`Actions`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SidebarActions {
    pending: Vec<SessionId>,
    sending: Vec<SessionId>,
    undo: Option<UndoOffer>,
}

/// What the shell shows of [`Actions`]: the drafts' text, which changes
/// with every key typed, isn't part of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ActionsShown {
    pub sidebar: SidebarActions,
    notice: Option<String>,
    close_held: Option<String>,
}

impl ActionsShown {
    pub fn of(actions: &Actions) -> Self {
        let focus = actions.focus();
        let mut pending: Vec<_> = focus.pending().collect();
        let mut sending: Vec<_> = actions.sending().collect();
        pending.sort_unstable();
        sending.sort_unstable();
        Self {
            sidebar: SidebarActions {
                pending,
                sending,
                undo: focus.undo_offer().cloned(),
            },
            notice: focus.notice().map(str::to_owned),
            close_held: actions.close_held().map(str::to_owned),
        }
    }
}

/// The sessions whose lines the sidebar lists and could show a hover card
/// for, kept until what the sidebar lists changes.
#[derive(Default)]
pub(super) struct Peekable {
    key: Option<(u64, Folds, Option<WorktreeRef>)>,
    sessions: HashSet<SessionId>,
}

pub(super) struct SidebarView {
    shell: WeakEntity<Shell>,
    scope: EntityId,
    /// The inputs it was last notified or drawn for.
    inputs: Option<SidebarInputs>,
    _observe: [Subscription; 3],
}

impl SidebarView {
    pub fn new(
        shell: &Entity<Shell>,
        peek: &Entity<HoverPeek>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = [
            cx.observe(shell, |this: &mut Self, shell, cx| {
                let inputs = shell.read(cx).sidebar_inputs(cx);
                if this.inputs.as_ref() != Some(&inputs) {
                    this.inputs = Some(inputs);
                    cx.notify();
                }
            }),
            cx.observe(peek, |_, _, cx| cx.notify()),
            // Its times went stale while the clock skipped it.
            cx.observe_window_visibility(window, |_, _, window, cx| {
                if window.is_visible() {
                    cx.notify();
                }
            }),
        ];
        cx.on_release(|this: &mut Self, cx| forget_spin_scope(this.scope, cx))
            .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(CLOCK).await;
                let alive = this.update_in(cx, |_, window, cx| {
                    if window.is_visible() {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            shell: shell.downgrade(),
            scope: cx.entity_id(),
            inputs: None,
            _observe: observe,
        }
    }

    /// Takes `inputs` as drawn, and answers whether they differ from those
    /// it was last notified or drawn for. A sidebar not drawn yet has no
    /// cached drawing for them to differ from.
    pub fn changed(&mut self, inputs: SidebarInputs) -> bool {
        let changed = self.inputs.as_ref().is_some_and(|last| *last != inputs);
        self.inputs = Some(inputs);
        changed
    }

    /// How a cached sidebar is laid out: it isn't measured from its rows.
    pub fn style() -> StyleRefinement {
        let mut frame = div().w(px(sidebar::WIDTH)).h(relative(1.)).flex_none();
        frame.style().clone()
    }
}

impl Shell {
    /// The sidebar's projects, cards and lines as the window shows them.
    pub(super) fn focus_model<'a>(&'a self, cx: &'a App) -> FocusModel<'a> {
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        let shown = Presentation {
            folds: Some(&self.folds),
            selected: self.shown_worktree(),
        };
        FocusModel::build(&self.model, view, shown)
    }

    /// The worktree whose cards show as selected.
    fn shown_worktree(&self) -> Option<&WorktreeRef> {
        self.worktree.as_ref().filter(|_| self.loose.is_none())
    }

    /// Whether the sidebar lists `session` with a line that can show a
    /// hover card. What it lists is found again only when it changes, not
    /// on each frame a pointer rests on a line.
    pub(super) fn peekable(&mut self, session: SessionId, cx: &App) -> bool {
        let key = (
            self.sidebar_rev,
            self.folds.clone(),
            self.shown_worktree().cloned(),
        );
        if self.peekable.key.as_ref() != Some(&key) {
            let focus = self.focus_model(cx);
            let sessions = peek::listed(&focus)
                .filter(|(_, row)| peek::eligible(Some(row), false))
                .map(|(id, _)| id)
                .collect();
            self.peekable = Peekable {
                key: Some(key),
                sessions,
            };
        }
        self.peekable.sessions.contains(&session)
    }

    pub(super) fn sidebar_inputs(&self, cx: &App) -> SidebarInputs {
        let mut marks: Vec<_> = (self.seen.iter())
            .map(|(&id, seen)| (id, seen.mark))
            .filter(|&(_, mark)| mark != Mark::None)
            .collect();
        marks.sort_unstable();
        SidebarInputs {
            rev: self.sidebar_rev,
            folds: self.folds.clone(),
            loaded: self.loaded,
            selected: self.selected(),
            worktree: self.shown_worktree().cloned(),
            can_act: self.hub.read(cx).state().can_act(),
            marks,
            actions: self.actions_shown.sidebar.clone(),
            peek: self.peek.read(cx).shown().map(|(session, _)| session),
            covered: self.covered() || self.chooser.is_some(),
            fullscreen: self.fullscreen,
        }
    }

    /// The sidebar as a child of the window, drawn again only when it was
    /// notified or this render changed what it shows; and the layer that
    /// turns its spinners, to paint over it.
    pub(super) fn sidebar_child(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let (sidebar, spinners) = match &self.sidebar {
            Some(both) => both.clone(),
            None => {
                let (shell, peek) = (cx.entity(), self.peek.clone());
                let sidebar = cx.new(|cx| SidebarView::new(&shell, &peek, window, cx));
                let spinners = cx.new(|_| Spinners::new(vec![sidebar.entity_id()]));
                self.sidebar = Some((sidebar.clone(), spinners.clone()));
                (sidebar, spinners)
            }
        };
        let layer = spinners.into_any_element();
        let inputs = self.sidebar_inputs(cx);
        let element = if sidebar.update(cx, |sidebar, _| sidebar.changed(inputs)) {
            sidebar.into_any_element()
        } else {
            sidebar.cached(SidebarView::style()).into_any_element()
        };
        (element, layer)
    }

    /// The sidebar's elements, for [`SidebarView`] to draw.
    fn sidebar_element(&self, this: &WeakEntity<Self>, cx: &App) -> AnyElement {
        let focus = self.focus_model(cx);
        let selected = self.selected();
        let peek = self.peek.read(cx);
        let hooks = peek::Hooks {
            peek: self.peek.downgrade(),
            shown: peek.shown().map(|(session, preview)| peek::Shown {
                session,
                preview: preview.clone(),
                branch: peek::branch(&focus, session),
            }),
        };
        let actions = Actions::global(cx).read(cx);
        let can_act = self.hub.read(cx).state().can_act();
        let props = sidebar::Props {
            loaded: self.loaded,
            selected,
            worktree: self.shown_worktree(),
            can_act,
            mark: &|id| self.mark(id),
            menu_ctx: &|id| MenuCtx {
                can_act,
                pending: actions.focus().is_pending(id),
                sending: actions.draft(id).is_some_and(|d| d.sending()),
            },
            peek: &hooks,
            top: sidebar::TopRow {
                fullscreen: self.fullscreen,
                channel: cfg!(debug_assertions).then_some(self.paths.channel.as_str()),
                drag: &self.drag,
            },
        };
        let toast = Shell::undo_toast(this, cx);
        let this = this.clone();
        sidebar::render(&focus, &props, toast, move |event, _, cx| {
            let _ = this.update(cx, |this, cx| this.sidebar_event(event, cx));
        })
        .into_any_element()
    }
}

impl Render for SidebarView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        tests::RENDERS.with(|n| n.set(n.get() + 1));
        let Some(shell) = self.shell.upgrade() else {
            return div().into_any_element();
        };
        let scope = cx.entity_id();
        let cx: &App = cx;
        let sidebar = shell.read(cx).sidebar_element(&self.shell, cx);
        spin_scope(scope, sidebar).into_any_element()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;
    use std::path::Path;

    use chasm_core::channel::{Channel, ChannelPaths};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::sync::SyncHub;

    thread_local! {
        /// How many times a sidebar rendered on this thread.
        pub static RENDERS: Cell<usize> = const { Cell::new(0) };
    }

    pub fn renders() -> usize {
        RENDERS.with(Cell::get)
    }

    fn mount(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            crate::chat::composer::init(cx);
            SyncHub::init_offline(cx);
            Actions::init(cx);
        });
        let channel = Channel::parse("test").unwrap();
        let paths = ChannelPaths::new(channel, Path::new("/nonexistent"), 0);
        let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(paths, window, cx));
        cx.run_until_parked();
        (shell, cx)
    }

    #[gpui::test]
    fn redraws_reuse_the_sidebar_until_what_it_shows_changes(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let drawn = renders();
        assert!(drawn > 0, "the sidebar never drew");

        // Typing changes a draft, which the sidebar doesn't show.
        let session = "00000000000000000000000001".parse().unwrap();
        cx.update(|_, cx| {
            Actions::global(cx).update(cx, |a, cx| {
                let empty = chasm_protocol::Draft {
                    rev: chasm_protocol::DraftRev(1),
                    text: String::new(),
                };
                a.live_draft(session, &empty, cx);
                a.edited(session, "typed", cx);
            })
        });
        // The shell draws again for its own reasons.
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(renders(), drawn, "the sidebar drew for nothing it shows");

        // A fold changes what it shows.
        shell.update(cx, |shell, cx| {
            shell.folds.toggle_snoozed();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(renders() > drawn, "the sidebar didn't draw a changed fold");
    }
}
