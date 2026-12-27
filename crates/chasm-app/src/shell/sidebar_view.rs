//! The sidebar as a view of its own, so a frame that changes nothing in it
//! reuses its last layout and paint instead of building every row again,
//! and a frame that scrolls it builds only the rows in view.
//!
//! GPUI redraws a cached view only when it is notified. Its own hover and
//! scroll notify it; what it shows of the [`Shell`] is compared as
//! [`SidebarInputs`] whenever the shell is notified, and the shell draws
//! it uncached in a frame whose render changed those inputs.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use chasm_client::{View, WorkspaceView};
use chasm_config::SidebarSort;
use chasm_editor::Editor;
use chasm_model::{ActionId, SessionId, TerminalId};
use chasm_protocol::{ProjectId, WorktreeRef};
use gpui::{
    AnyElement, App, Context, Entity, EntityId, IntoElement, ListAlignment, ListState, Render,
    StyleRefinement, Subscription, Task, WeakEntity, Window, div, list, prelude::*, px, relative,
};

use super::Shell;
use crate::actions::Actions;
use crate::actions::focus::UndoOffer;
use crate::icons::{Spinners, forget_spin_scope, spin_scope};
use crate::sidebar::focus::{FocusModel, Gone, Held, Presentation, Sorting};
use crate::sidebar::folds::Folds;
use crate::sidebar::menu::MenuCtx;
use crate::sidebar::peek::{self, HoverPeek};
use crate::sidebar::worktree_hover::WorktreeHover;
use crate::sidebar::{self, Item, ItemKey, Mark, SidebarModel};
use crate::text_size::TextSize;
use crate::workspace::Selection;

/// The longest the sidebar goes without a redraw while nothing else
/// changes it, so its other minute-grained times ("wakes in 2h") stay current.
pub(super) const CLOCK: Duration = Duration::from_secs(30);

/// What the sidebar shows of the shell besides its own hover and scroll.
/// Equal inputs draw the same sidebar.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SidebarInputs {
    /// Counts the `Index` and `Workspace` views the shell took in.
    pub rev: u64,
    pub folds: Folds,
    pub loaded: bool,
    pub selected: Option<Selection>,
    /// The sessions whose lines are chosen together.
    pub chosen: Vec<SessionId>,
    /// The worktrees whose branch rows are chosen together.
    pub chosen_worktrees: Vec<WorktreeRef>,
    pub worktree: Option<WorktreeRef>,
    pub can_act: bool,
    /// The buttons of rows and headings show: chasmd takes actions and what
    /// the sidebar lists is current, whatever chat still loads.
    pub lists_current: bool,
    /// The shells' marks other than none.
    pub marks: Vec<(TerminalId, Mark)>,
    pub actions: SidebarActions,
    /// The session whose hover card shows.
    pub peek: Option<SessionId>,
    /// Whether an overlay covers the window, which takes the pointer's
    /// hover from the sidebar's rows.
    pub covered: bool,
    pub controls: crate::titlebar::Controls,
    /// The text size, which changes every row's height.
    pub text_size: TextSize,
    /// The sidebar's width, in design px.
    pub width: f32,
    /// The runaways it shows.
    pub chips: crate::resources::Chips,
    /// The ports its lines show.
    pub ports: crate::resources::Ports,
    /// The server they are on, and where they are forwarded to.
    pub server: Option<crate::remote_ports::ServerPorts>,
    /// The lines of processes Chasm didn't start it shows.
    pub strays: crate::resources::Strays,
    /// What the agent whose hover card shows uses, while it runs.
    pub peek_memory: Option<String>,
    /// The profile button, with two profiles or more.
    pub profile: Option<crate::switcher::ButtonState>,
    /// The key that opens a project, which the empty sidebar names.
    pub open_key: Option<String>,
    /// Where the project being dragged would land, once seen over a
    /// row: `None` in it where it can't or would stay.
    pub drop: Option<Option<crate::sidebar::folds::DropAt>>,
    /// Where the worktree being dragged would land, the same way.
    pub worktree_drop: Option<Option<crate::sidebar::folds::WorktreeDropAt>>,
    /// Where the tab whose line is dragged would land, the same way.
    pub tab_drop: Option<Option<crate::sidebar::folds::TabDropAt>>,
    /// The merges and removals on worktrees' lines.
    pub ops: std::collections::HashMap<WorktreeRef, sidebar::WorktreeOp>,
    /// The merges that landed lately, by the worktree of the branch they
    /// landed on.
    pub landed: std::collections::HashMap<WorktreeRef, sidebar::merge::LandedCount>,
    /// The devices that run or are about to, by worktree.
    pub devices: std::collections::HashMap<WorktreeRef, (super::DeviceMark, gpui::SharedString)>,
    /// Motion is reduced.
    pub still: bool,
    pub order: SidebarOrder,
    /// The projects' icons, unless they are off.
    pub icons: Option<sidebar::project_icon::Icons>,
    pub hide_chevrons: bool,
    /// A worktree with one agent is one row.
    pub compact: bool,
    /// The project being renamed inline in its sidebar heading, if any.
    pub renaming: Option<(ProjectId, Entity<Editor>)>,
    /// The project whose GitHub popover is open.
    pub github_open: Option<ProjectId>,
    /// The rows are the last run's, until the live ones are in.
    pub ghost: bool,
}

/// How the sidebar is ordered: see [`Sorting`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SidebarOrder {
    pub sort: SidebarSort,
    pub held: Option<Rc<Held>>,
}

impl SidebarOrder {
    pub(super) fn sorting(&self) -> Sorting<'_> {
        match self.sort {
            SidebarSort::Manual => Sorting::Manual,
            SidebarSort::Activity => Sorting::Activity(self.held.as_deref()),
        }
    }
}

/// What the sidebar shows of [`Actions`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SidebarActions {
    /// Sorted.
    pending: Vec<SessionId>,
    /// Sorted.
    sending: Vec<SessionId>,
    /// The sessions being archived, sorted, each with its group.
    archiving: Vec<(SessionId, Option<ActionId>)>,
    /// The blank sessions others were started from, sorted.
    retiring: Vec<SessionId>,
    pub undo: Option<UndoOffer>,
}

impl SidebarActions {
    pub fn retiring(&self) -> &[SessionId] {
        &self.retiring
    }

    pub fn archiving(&self) -> &[(SessionId, Option<ActionId>)] {
        &self.archiving
    }

    pub fn is_pending(&self, session: SessionId) -> bool {
        self.pending.binary_search(&session).is_ok()
    }

    /// What besides its row decides what `session`'s menu offers.
    pub fn menu_ctx(&self, session: SessionId, can_act: bool) -> MenuCtx {
        MenuCtx {
            can_act,
            pending: self.is_pending(session),
            sending: self.sending.binary_search(&session).is_ok(),
            archiving: (self.archiving.binary_search_by_key(&session, |(s, _)| *s)).is_ok(),
        }
    }
}

/// What the shell shows of [`Actions`]: the drafts' text, which changes
/// with every key typed, isn't part of it. The shell draws from it rather
/// than from [`Actions`], so a change to nothing it shows, such as a draft
/// saved in the background, draws no frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ActionsShown {
    pub sidebar: SidebarActions,
    pub notice: Option<String>,
    pub close_held: Option<String>,
}

impl ActionsShown {
    pub fn of(actions: &Actions) -> Self {
        let focus = actions.focus();
        let mut pending: Vec<_> = focus.pending().collect();
        let mut sending: Vec<_> = actions.sending().collect();
        pending.sort_unstable();
        sending.sort_unstable();
        let mut archiving: Vec<_> = focus.archiving().collect();
        archiving.sort_unstable();
        let mut retiring: Vec<_> = actions.retiring().collect();
        retiring.sort_unstable();
        Self {
            sidebar: SidebarActions {
                pending,
                sending,
                archiving,
                retiring,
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
    key: Option<ListKey>,
    sessions: HashSet<SessionId>,
    /// Those of them whose row stands for their worktree too: a worker
    /// nested under its lead, or the one agent of a compact worktree.
    nested: HashSet<SessionId>,
}

/// What the sidebar lists is found from these.
pub(super) struct Sources {
    pub model: Rc<SidebarModel>,
    pub view: Option<WorkspaceView>,
    pub folds: Folds,
    pub worktree: Option<WorktreeRef>,
    pub strays: crate::resources::StrayShape,
    pub order: SidebarOrder,
    pub snoozed_showing: Option<SessionId>,
    pub busy: Vec<WorktreeRef>,
    pub gone: Gone,
}

self_cell::self_cell!(
    /// The sidebar's lines as found from their [`Sources`], kept with them
    /// for the list's rows, which draw after the sidebar renders.
    pub(super) struct Listing {
        owner: Sources,
        #[covariant]
        dependent: FocusModel,
    }
);

/// The `Index` and `Workspace` revision, folds, worktree in view,
/// worktrees with processes Chasm didn't start, order, snoozed session in
/// view, worktrees being set up, merged or removed, and whether a worktree
/// with one agent is one row, that what the sidebar lists is found from.
pub(super) type ListKey = (
    u64,
    Folds,
    Option<WorktreeRef>,
    crate::resources::StrayShape,
    SidebarOrder,
    Option<SessionId>,
    Vec<WorktreeRef>,
    bool,
);

/// What the sidebar lists, and the list's rows for it.
pub(super) struct Listed {
    pub key: ListKey,
    pub listing: Rc<Listing>,
    pub keys: Vec<ItemKey>,
    pub items: Rc<Vec<Item>>,
    pub ghost: bool,
}

/// The live rows taking over the afterimage's: see [`sidebar::Swap`].
struct Handover {
    at: std::time::Instant,
    before: Rc<Listing>,
    was: HashSet<sidebar::LineId>,
    is: HashSet<sidebar::LineId>,
    /// The live rows there was none of before, by their place.
    new: HashSet<usize>,
    /// The rows there are none of any more and how tall they were, by the
    /// place of the live row they stood before.
    gone: Vec<(usize, Item, gpui::Pixels)>,
}

/// Builds a [`Listed`] section snapshot from one [`Shell`]'s host-local
/// state, or from its afterimage until that is in.
pub(super) fn build_listed(key: ListKey, shell: &Shell, cx: &App) -> Listed {
    let ghost = shell.ghost();
    let view = match (ghost, shell.hub.read(cx).view(&shell.workspace)) {
        (Some(ghost), _) => Some(ghost.view.clone()),
        (None, Some((View::Workspace(view), _))) => Some(view.clone()),
        _ => None,
    };
    let model = match ghost {
        Some(ghost) => ghost.model.clone(),
        None if shell.rows_wait() => Default::default(),
        None => shell.model.clone(),
    };
    let sources = Sources {
        model,
        view,
        folds: key.1.clone(),
        worktree: key.2.clone(),
        strays: key.3.clone(),
        order: key.4.clone(),
        snoozed_showing: key.5,
        busy: key.6.clone(),
        gone: shell.gone.clone(),
    };
    let listing = Listing::new(sources, |s| {
        let shown = Presentation {
            folds: Some(&s.folds),
            selected: s.worktree.as_ref(),
            showing: s.snoozed_showing.map(Selection::Agent),
            strays: &s.strays.0,
            busy: &s.busy,
            removed: &s.strays.1,
            order: s.view.as_ref().map_or(&[], |v| &v.sidebar_projects),
            worktrees: None,
            sorting: s.order.sorting(),
            gone: Some(&s.gone),
        };
        FocusModel::build(&s.model, s.view.as_ref(), shown)
    });
    let (keys, items): (Vec<_>, Vec<_>) = sidebar::items(listing.borrow_dependent())
        .into_iter()
        .unzip();
    Listed {
        key,
        listing: Rc::new(listing),
        keys,
        items: Rc::new(items),
        ghost: ghost.is_some(),
    }
}

/// How far past its ends the list lays rows out, so they are measured
/// before they scroll into view.
pub(super) const OVERDRAW: f32 = 200.;

/// How near the list's top or bottom a dragged project scrolls it, and
/// how far each move of the pointer there does.
pub(super) const DRAG_EDGE: f32 = 28.;
pub(super) const DRAG_STEP: f32 = 14.;

/// The height a row not yet laid out counts for, so the list scrolls as
/// far as its rows are likely to reach before they are measured.
pub(super) const ROW_HINT: f32 = 60.;

pub(super) struct SidebarView {
    shell: WeakEntity<Shell>,
    scope: EntityId,
    /// The inputs it was last notified or drawn for.
    inputs: Option<SidebarInputs>,
    /// The inputs its rows were last measured for.
    measured: Option<SidebarInputs>,
    /// The theme colour revision it was last drawn for.
    color_revision: crate::style::ColorRevision,
    list: ListState,
    listed: Option<Listed>,
    handover: Option<Rc<Handover>>,
    /// The redraw due when a time it shows next reads differently, and
    /// when that is. One for the whole sidebar, however many clocks tick.
    wake: Option<(i64, Task<()>)>,
    /// The line or project heading to scroll into view once drawn.
    reveal: Option<Revealing>,
    /// The attention line under the search field showed when last drawn.
    attention_line: bool,
    /// The last press of the pointer was on a button that takes its row
    /// away.
    took_row: Rc<Cell<bool>>,
    _observe: [Subscription; 4],
}

struct Revealing {
    line: sidebar::Reveal,
    /// The list row that holds it.
    item: usize,
    /// The list row that holds the heading shown with it.
    heading_item: Option<usize>,
    /// How many times the list scrolled to the row as the line wasn't
    /// drawn: rows not yet measured are where their height is guessed,
    /// so the row can be elsewhere once they are.
    tries: u8,
    /// Until when it waits for the list to show its target, as the
    /// selection that lists it may still be on its way; without, a
    /// target not listed ends it.
    waits: Option<std::time::Instant>,
}

/// How long a reveal waits for its target to be listed.
const REVEAL_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// How many times a reveal scrolls to a row before giving up on it.
const REVEAL_TRIES: u8 = 4;

impl SidebarView {
    pub fn new(
        shell: &Entity<Shell>,
        peek: &Entity<HoverPeek>,
        worktree: WeakEntity<WorktreeHover>,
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
                if crate::dev_control::shown(window) {
                    cx.notify();
                }
            }),
            cx.observe_global::<chasm_ui::theme::Theme>(|this: &mut Self, cx| {
                if this.color_revision.changed(cx) {
                    cx.notify();
                }
            }),
        ];
        cx.on_release(|this: &mut Self, cx| forget_spin_scope(this.scope, cx))
            .detach();
        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        let hover = peek.downgrade();
        // Its cards go as the list scrolls.
        list.set_scroll_handler(move |_, _, cx| {
            let _ = hover.update(cx, |peek, cx| peek.dismiss(false, cx));
            let _ = worktree.update(cx, |h, cx| h.dismiss(false, cx));
        });
        Self {
            shell: shell.downgrade(),
            scope: cx.entity_id(),
            inputs: None,
            measured: None,
            color_revision: crate::style::ColorRevision::current(cx),
            list,
            listed: None,
            handover: None,
            wake: None,
            reveal: None,
            attention_line: false,
            took_row: Rc::default(),
            _observe: observe,
        }
    }

    /// Scrolls, once drawn again, just far enough to show the line that
    /// shows `selection`. Only this moves the list for a selection: what
    /// else changes keeps the row at its top.
    pub fn reveal(&mut self, selection: Selection, cx: &mut Context<Self>) {
        self.reveal = Some(Revealing {
            line: sidebar::Reveal::new(selection),
            item: 0,
            heading_item: None,
            tries: 0,
            waits: None,
        });
        cx.notify();
    }

    /// Scrolls, once drawn again, just far enough to show `project`'s heading.
    pub fn reveal_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.reveal = Some(Revealing {
            line: sidebar::Reveal::project(project),
            item: 0,
            heading_item: None,
            tries: 0,
            waits: None,
        });
        cx.notify();
    }

    /// Scrolls, once drawn again, just far enough to show `line`, with its
    /// project's heading when both fit; waits a moment for the list to
    /// show it, as when what was just selected is yet to be listed.
    pub fn reveal_awaited(&mut self, line: sidebar::Reveal, cx: &mut Context<Self>) {
        self.reveal = Some(Revealing {
            line,
            item: 0,
            heading_item: None,
            tries: 0,
            waits: Some(std::time::Instant::now() + REVEAL_WAIT),
        });
        cx.notify();
    }

    /// Whether `self.reveal` is already targeting `project`.
    pub fn revealing_project(&self, project: &ProjectId) -> bool {
        self.reveal.as_ref().is_some_and(
            |r| matches!(&r.line.target, sidebar::RevealTarget::Project(p) if p == project),
        )
    }

    /// Scrolls to the line or heading being revealed, as drawn: by as little
    /// as shows it; or, when the list didn't draw it, to its row first, and
    /// to the line once that is drawn.
    ///
    /// For a project heading reveal, confirms the heading's painted bounds sit
    /// inside the viewport before notifying the shell so an inline rename
    /// editor is never focused while the heading is still offscreen or in
    /// measurement-only overdraw.
    fn scroll_to_revealed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reveal) = self.reveal.take() else {
            return;
        };
        let target_project = match &reveal.line.target {
            sidebar::RevealTarget::Project(id) => Some(id.clone()),
            _ => None,
        };
        // Scrolled to, it is drawn again to show the heading too, which
        // may only now be drawn.
        let settles = target_project.is_some() || reveal.line.heading.is_some();
        let view = self.list.viewport_bounds();
        let heading_drawn = (reveal.line.heading.as_ref()).is_none_or(|(_, p)| p.get().is_some());
        match reveal.line.span(view.size.height) {
            // Its heading, above it, isn't drawn to measure: to it first.
            Some(_) if !heading_drawn && reveal.tries < REVEAL_TRIES => {
                if let Some(item) = reveal.heading_item {
                    self.list.scroll_to_reveal_item(item);
                }
                self.reveal = Some(Revealing {
                    tries: reveal.tries + 1,
                    ..reveal
                });
                cx.defer_in(window, |_, _, cx| cx.notify());
            }
            Some(line) => {
                let distance = sidebar::reveal_distance(line, view);
                if distance != px(0.) {
                    self.list.scroll_by(distance);
                    if settles && reveal.tries < REVEAL_TRIES {
                        self.reveal = Some(Revealing {
                            tries: reveal.tries + 1,
                            ..reveal
                        });
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    } else if let Some(project) = target_project {
                        let shell = self.shell.clone();
                        cx.defer_in(window, move |_, _, cx| {
                            let _ = shell.update(cx, |shell, _| {
                                shell.project_rename_reveal_failed(&project)
                            });
                        });
                    } else {
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                } else if let Some(project) = target_project {
                    let shell = self.shell.clone();
                    cx.defer_in(window, move |_, _, cx| {
                        let _ = shell
                            .update(cx, |shell, cx| shell.project_rename_revealed(project, cx));
                    });
                }
            }
            None if reveal.tries < REVEAL_TRIES => {
                self.list.scroll_to_reveal_item(reveal.item);
                let defer = settles;
                self.reveal = Some(Revealing {
                    tries: reveal.tries + 1,
                    ..reveal
                });
                if defer {
                    cx.defer_in(window, |_, _, cx| cx.notify());
                } else {
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                }
            }
            None => {
                if let Some(project) = target_project {
                    let shell = self.shell.clone();
                    cx.defer_in(window, move |_, _, cx| {
                        let _ = shell
                            .update(cx, |shell, _| shell.project_rename_reveal_failed(&project));
                    });
                }
            }
        }
    }

    /// Takes `inputs` as drawn, and answers whether they or the active colour
    /// scheme differ from what it was last notified or drawn for. A sidebar
    /// not drawn yet has no cached drawing for them to differ from.
    pub fn changed(&mut self, inputs: SidebarInputs, cx: &App) -> bool {
        let colors_changed = self.color_revision.changed(cx);
        let inputs_changed = self.inputs.as_ref().is_some_and(|last| *last != inputs);
        self.inputs = Some(inputs);
        colors_changed || inputs_changed
    }

    /// How a cached sidebar is laid out: it isn't measured from its rows.
    pub fn style(width: f32) -> StyleRefinement {
        let mut frame = div().w(crate::style::r(width)).h(relative(1.)).flex_none();
        frame.style().clone()
    }

    /// Finds what the sidebar lists for `key` again, and tells the list
    /// which of its rows changed: those kept keep their place under a
    /// still scroll, and are measured again.
    fn relist(&mut self, key: ListKey, shell: &Shell, cx: &App) {
        #[cfg(test)]
        tests::LISTINGS.with(|n| n.set(n.get() + 1));
        let ghost = shell.ghost();
        let Listed {
            listing,
            keys,
            items,
            ..
        } = build_listed(key.clone(), shell, cx);
        let old = self.listed.as_ref().map_or(&[][..], |l| &l.keys[..]);
        let head = old.iter().zip(&keys).take_while(|(a, b)| a == b).count();
        let (old_rest, new_rest) = (&old[head..], &keys[head..]);
        let tail = (old_rest.iter().rev())
            .zip(new_rest.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        self.handover = (self.listed.as_ref())
            .filter(|l| l.ghost && ghost.is_none() && !cx.reduce_motion())
            .map(|l| {
                Rc::new(Handover {
                    at: std::time::Instant::now(),
                    before: l.listing.clone(),
                    was: sidebar::LineId::all(l.listing.borrow_dependent()),
                    is: sidebar::LineId::all(listing.borrow_dependent()),
                    new: (keys.iter().enumerate())
                        .filter(|(_, key)| !l.keys.contains(key))
                        .map(|(ix, _)| ix)
                        .collect(),
                    gone: (l.keys.iter().zip(l.items.iter()).enumerate())
                        .filter(|(_, (key, _))| !keys.contains(key))
                        .filter_map(|(ix, (_, item))| {
                            let height = self.list.bounds_for_item(ix)?.size.height;
                            // Before the first row that stayed after it.
                            let next = (l.keys[ix + 1..].iter())
                                .find_map(|key| keys.iter().position(|k| k == key))
                                .unwrap_or(keys.len());
                            Some((next, *item, height))
                        })
                        .collect(),
                })
            })
            .or_else(|| self.handover.take().filter(|_| ghost.is_none()));
        // The row at the top stays there, unless the list is at its top
        // or focus mode came or went, which starts it at its top.
        let refocused = (self.listed.as_ref()).is_some_and(|l| l.key.1.focused != key.1.focused);
        let top = self.list.logical_scroll_top();
        let kept = (!refocused && (top.item_ix > 0 || top.offset_in_item > px(0.)))
            .then(|| old.get(top.item_ix))
            .flatten()
            .and_then(|key| keys.iter().position(|k| k == key));
        self.list
            .splice(head..old.len() - tail, keys.len() - head - tail);
        if let Some(item_ix) = kept {
            self.list.scroll_to(gpui::ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            });
        } else if refocused {
            self.list.scroll_to(gpui::ListOffset::default());
        }
        self.list = self
            .list
            .clone()
            .with_uniform_item_height(px(ROW_HINT) * chasm_ui::theme::zoom(cx));
        self.measured = None;
        self.listed = Some(Listed {
            key,
            listing,
            keys,
            items,
            ghost: ghost.is_some(),
        });
    }
}

impl Shell {
    /// Scrolls the sidebar just far enough to show the line of
    /// `selection`, as a keyboard step to it does.
    pub(super) fn reveal_line(&self, selection: Selection, cx: &mut Context<Self>) {
        if let Some((sidebar, _)) = &self.sidebar {
            sidebar.update(cx, |sidebar, cx| sidebar.reveal(selection, cx));
        }
    }

    /// Scrolls the sidebar just far enough to show `project`'s heading.
    pub(super) fn reveal_project(&self, project: ProjectId, cx: &mut Context<Self>) {
        if let Some((sidebar, _)) = &self.sidebar {
            sidebar.update(cx, |sidebar, cx| sidebar.reveal_project(project, cx));
        }
    }

    /// Scrolls the sidebar just far enough to show `line` with its
    /// project's heading, once listed. A hidden sidebar isn't scrolled: it
    /// shows wherever it was.
    pub(super) fn reveal_in_project(&self, line: sidebar::Reveal, cx: &mut Context<Self>) {
        if let Some((sidebar, _)) = &self.sidebar
            && !self.sidebar_hidden
        {
            sidebar.update(cx, |sidebar, cx| sidebar.reveal_awaited(line, cx));
        }
    }

    /// Starts revealing `project`'s heading if the sidebar isn't already doing so.
    pub(super) fn ensure_reveal_project(&self, project: ProjectId, cx: &mut Context<Self>) {
        if let Some((sidebar, _)) = &self.sidebar
            && !sidebar.read(cx).revealing_project(&project)
        {
            sidebar.update(cx, |sidebar, cx| sidebar.reveal_project(project, cx));
        }
    }

    /// The sidebar's projects, cards and lines as the window shows them.
    pub(super) fn focus_model<'a>(&'a self, cx: &'a App) -> FocusModel<'a> {
        let busy = self.busy_worktrees(cx);
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(self.ops.picked_view(view)),
            _ => None,
        };
        let view = view.as_deref();
        let shown = Presentation {
            folds: Some(&self.folds),
            selected: self.shown_worktree(),
            showing: self.selected(),
            strays: &self.stray_shape.0,
            busy: &busy,
            removed: &self.stray_shape.1,
            order: view.map_or(&[], |v| &v.sidebar_projects),
            worktrees: None,
            sorting: match self.sidebar_order().sort {
                SidebarSort::Manual => Sorting::Manual,
                SidebarSort::Activity => Sorting::Activity(self.sort_held.as_deref()),
            },
            gone: Some(&self.gone),
        };
        FocusModel::build(&self.model, view, shown)
    }

    /// How the sidebar is ordered now.
    pub(super) fn sidebar_order(&self) -> SidebarOrder {
        let sort = sidebar::SortChoice::effective(self.sort_choice, self.sidebar_sort_config);
        SidebarOrder {
            sort,
            held: self
                .sort_held
                .clone()
                .filter(|_| sort == SidebarSort::Activity),
        }
    }

    /// Orders the sidebar `sort`, as its sort button chose: over the
    /// config until that changes, or as the config says.
    pub(super) fn set_sidebar_sort(&mut self, sort: SidebarSort, cx: &mut Context<Self>) {
        let over = self.sidebar_sort_config;
        self.sort_choice = (sort != over).then_some(sidebar::SortChoice { sort, over });
        self.sort_held = None;
        self.display_dirty = true;
        self.save_display_state(cx);
        cx.notify();
    }

    /// Holds the sidebar's order while the pointer is over its rows, so
    /// they don't move under it, or lets it go.
    pub(super) fn hold_sidebar_order(&mut self, hold: bool, cx: &mut Context<Self>) {
        if hold == self.sort_held.is_some() {
            return;
        }
        self.sort_held = match hold {
            true if self.sidebar_order().sort == SidebarSort::Activity => {
                Some(Rc::new(self.focus_model(cx).held()))
            }
            _ => None,
        };
        cx.notify();
    }

    /// The sidebar's projects as they would be listed out of focus mode
    /// and unfolded: every live or kept one, for what acts on a project
    /// whatever the sidebar shows.
    pub(super) fn all_projects<'a>(&'a self, cx: &'a App) -> FocusModel<'a> {
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        let shown = Presentation {
            strays: &self.stray_shape.0,
            removed: &self.stray_shape.1,
            order: view.map_or(&[], |v| &v.sidebar_projects),
            worktrees: Some(&self.folds.worktrees),
            ..Presentation::default()
        };
        FocusModel::build(&self.model, view, shown)
    }

    /// The worktree whose cards show as selected.
    pub(super) fn shown_worktree(&self) -> Option<&WorktreeRef> {
        self.worktree.as_ref().filter(|_| self.loose.is_none())
    }

    /// [`Self::shown_worktree`], or the afterimage's until it has one.
    fn drawn_worktree(&self) -> Option<&WorktreeRef> {
        match self.ghost() {
            Some(ghost) => ghost.worktree.as_ref(),
            None => self.staged_worktree().or(self.shown_worktree()),
        }
    }

    /// Whether the sidebar lists `session` with a line that can show a
    /// hover card. What it lists is found again only when it changes, not
    /// on each frame a pointer rests on a line.
    pub(super) fn peekable(&mut self, session: SessionId, cx: &App) -> bool {
        let key = self.list_key(cx);
        if self.peekable.key.as_ref() != Some(&key) {
            let focus = self.focus_model(cx);
            let sessions = peek::listed(&focus)
                .filter(|(_, row)| peek::eligible(Some(row), false))
                .map(|(id, _)| id)
                .collect();
            let nested = (focus.projects.iter())
                .flat_map(|p| &p.cards)
                .flat_map(|c| &c.workers)
                .flat_map(|w| w.lines())
                .filter_map(|l| l.agent().map(|a| a.id))
                .chain(
                    (focus.projects.iter())
                        .flat_map(|p| &p.cards)
                        .filter(|_| self.compact_worktrees)
                        .filter_map(|c| c.sole_agent().map(|a| a.id)),
                )
                .collect();
            self.peekable = Peekable {
                key: Some(key),
                sessions,
                nested,
            };
        }
        self.peekable.sessions.contains(&session)
    }

    /// Whether the sidebar's row of `session` stands for its worktree too,
    /// as a nested worker's and a compact worktree's do, as of the last [`Self::peekable`].
    pub(super) fn nested(&self, session: SessionId) -> bool {
        self.peekable.nested.contains(&session)
    }

    /// The worktrees whose lines tell of a setup, merge or removal, in
    /// order.
    fn busy_worktrees(&self, cx: &App) -> Vec<WorktreeRef> {
        let mut busy: Vec<_> = self.worktree_ops(cx).into_keys().collect();
        busy.sort_unstable_by(|a, b| (&a.project, &a.path).cmp(&(&b.project, &b.path)));
        busy
    }

    /// What the sidebar's listing is found from, as it is now.
    pub(super) fn list_key(&self, cx: &App) -> ListKey {
        (
            self.sidebar_rev,
            self.ghost().map_or(&self.folds, |g| &g.folds).clone(),
            self.drawn_worktree().cloned(),
            self.stray_shape.clone(),
            self.sidebar_order(),
            self.snoozed_showing(),
            self.busy_worktrees(cx),
            self.compact_worktrees,
        )
    }

    /// The session in view if it is snoozed, which the sidebar shows
    /// under the Snoozed group's heading even while the group is closed.
    fn snoozed_showing(&self) -> Option<SessionId> {
        match self.selected()? {
            Selection::Agent(id) => self.model.agent(id).filter(|a| a.snoozed()).map(|a| a.id),
            Selection::Terminal(_) => None,
        }
    }

    /// The shells' marks other than none, in order.
    pub(super) fn marks(&self) -> Vec<(TerminalId, Mark)> {
        let mut marks: Vec<_> = (self.seen.iter())
            .map(|(&id, seen)| (id, seen.mark))
            .filter(|&(_, mark)| mark != Mark::None)
            .collect();
        marks.sort_unstable();
        marks
    }

    pub(super) fn sidebar_inputs(&self, cx: &App) -> SidebarInputs {
        let marks = self.marks();
        let peek = self.peek.read(cx).shown().map(|(session, _)| session);
        // The shell draws a nested worker's card, numbers and all.
        let peek_memory = peek.filter(|s| !self.nested(*s)).and_then(|session| {
            let jobs = crate::resources::Latest::get_for(self.host.id(), cx)?;
            let total = crate::resources::of_agent(&jobs, session)
                .map(|job| job.footprint)
                .reduce(|a, b| a + b)?;
            Some(crate::fmt::bytes(total))
        });
        SidebarInputs {
            rev: self.sidebar_rev,
            folds: self.ghost().map_or(&self.folds, |g| &g.folds).clone(),
            loaded: (self.loaded && !self.rows_wait()) || self.ghost().is_some(),
            selected: self
                .ghost()
                .map_or_else(|| self.drawn_selection(), |g| g.selected),
            chosen: self.chosen.ids().to_vec(),
            chosen_worktrees: self.chosen_worktrees.ids().to_vec(),
            worktree: self.drawn_worktree().cloned(),
            can_act: self.hub.read(cx).state().can_act(),
            lists_current: self.lists_current(cx),
            marks,
            actions: self.actions_shown.sidebar.clone(),
            peek,
            covered: self.sidebar_covered(),
            controls: self.controls,
            text_size: self.text_size,
            width: self.sidebar_width,
            chips: self.chips.clone(),
            ports: self.ports.clone(),
            server: self.server_ports(cx),
            strays: self.strays.clone(),
            peek_memory,
            profile: self.profile_button(),
            open_key: self.keymap.shortcut(crate::prefix::Cmd::OpenProject),
            drop: self.project_drop.clone(),
            worktree_drop: self.worktree_drop.clone(),
            tab_drop: self.tab_drop.clone(),
            ops: self.worktree_ops(cx),
            landed: sidebar::merge::landed(&self.model),
            devices: self.device_marks(cx),
            still: cx.reduce_motion(),
            order: self.sidebar_order(),
            icons: self.project_icons.shown(),
            hide_chevrons: self.hide_project_chevrons,
            compact: self.compact_worktrees,
            renaming: self
                .renaming
                .as_ref()
                .and_then(|r| r.project().map(|id| (id.clone(), r.editor.clone()))),
            github_open: self.github.as_ref().map(|o| o.project().clone()),
            ghost: self.ghost().is_some(),
        }
    }

    /// The sidebar as a child of the window, drawn again only when it was
    /// notified or this render changed what it shows; and the layer that
    /// turns its spinners, to paint over it, with the scope it paints them
    /// in.
    pub(super) fn sidebar_child(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Entity<Spinners>, gpui::EntityId) {
        let (sidebar, spinners) = match &self.sidebar {
            Some(both) => both.clone(),
            None => {
                let (shell, peek) = (cx.entity(), self.peek.clone());
                let worktree = self.worktree_hover.downgrade();
                let sidebar = cx.new(|cx| SidebarView::new(&shell, &peek, worktree, window, cx));
                // The pane's spinners turn in the same layer.
                let scopes = vec![sidebar.entity_id(), cx.entity_id()];
                let spinners = cx.new(|_| Spinners::new(scopes));
                self.sidebar = Some((sidebar.clone(), spinners.clone()));
                (sidebar, spinners)
            }
        };
        let scope = sidebar.entity_id();
        // A drag let go anywhere takes its indicator with it.
        if !cx.has_active_drag() {
            self.project_drop = None;
            self.worktree_drop = None;
            self.tab_drop = None;
        }
        let inputs = self.sidebar_inputs(cx);
        let width = inputs.width;
        // Its own hover card must be laid out for a page that comes under
        // it to keep clear of it: see `chasm_ui::float`.
        let floats = inputs.peek.is_some() && self.browser_shown_for(cx).is_some();
        let changed = sidebar.update(cx, |sidebar, cx| sidebar.changed(inputs, cx));
        let element = if changed || floats {
            sidebar.into_any_element()
        } else {
            chasm_ui::float::cached(sidebar, SidebarView::style(width), window, cx)
        };
        (element, spinners, scope)
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        tests::RENDERS.with(|n| n.set(n.get() + 1));
        let Some(shell) = self.shell.upgrade() else {
            return div().into_any_element();
        };
        let shell = shell.read(cx);
        let inputs = shell.sidebar_inputs(cx);
        let key = shell.list_key(cx);
        if self.listed.as_ref().is_none_or(|l| l.key != key) {
            // A snoozed session coming into view shows its row under the
            // closed group's heading, at the list's end: scroll to it.
            let was = self.listed.as_ref().and_then(|l| l.key.5);
            if let Some(id) = key.5.filter(|id| was != Some(*id) && !key.1.snoozed_open)
                && self.reveal.is_none()
            {
                self.reveal = Some(Revealing {
                    line: sidebar::Reveal::new(Selection::Agent(id)),
                    item: 0,
                    heading_item: None,
                    tries: 0,
                    waits: None,
                });
            }
            self.relist(key, shell, cx);
            // The row under the pointer may be another now.
            chasm_ui::fade::Hover::settle(window);
        }
        let Some(listed) = &self.listed else {
            return div().into_any_element();
        };
        // Rows shrink away while the live ones take over.
        self.handover = (self.handover.take()).filter(|h| h.at.elapsed() < super::dimmed::BRIGHTEN);
        if self.handover.is_some() {
            self.measured = None;
        }
        if self.handover.is_some() || (shell.sidebar_rest(cx)).fades() {
            window.request_animation_frame();
        }
        // What the rows show changed, which can change their heights.
        if self.measured.as_ref() != Some(&inputs) {
            self.list.remeasure_items(0..listed.keys.len());
            self.measured = Some(inputs.clone());
        }
        let focus = listed.listing.borrow_dependent();
        // The attention line coming or going moves the list's top: a list
        // scrolled away from its top scrolls with it, so what shows stays
        // where it was on screen.
        let attention_line = focus.attention.needs_you + focus.attention.unread > 0;
        if attention_line != self.attention_line {
            self.attention_line = attention_line;
            let top = self.list.logical_scroll_top();
            if top.item_ix > 0 || top.offset_in_item > px(0.) {
                let by = px(sidebar::ATTENTION_LINE) * chasm_ui::theme::zoom(cx);
                self.list.scroll_by(if attention_line { by } else { -by });
            }
        }
        let mut reveal_failed = None;
        let mut awaiting = false;
        if let Some(reveal) = &mut self.reveal {
            reveal.line.placed.set(None);
            if let Some((_, heading)) = &reveal.line.heading {
                heading.set(None);
            }
            let heading = (reveal.line.heading.as_ref()).and_then(|(p, _)| {
                let target = sidebar::RevealTarget::Project(p.clone());
                Some((
                    sidebar::item_showing(focus, &listed.items, &target)?,
                    p.clone(),
                ))
            });
            let item = sidebar::item_showing(focus, &listed.items, &reveal.line.target);
            match (item, heading) {
                (Some(item), heading) => {
                    reveal.item = item;
                    reveal.heading_item = heading.map(|(item, _)| item);
                }
                // A project listed without the target, as one folded,
                // shows its heading instead.
                (None, Some((item, project))) => {
                    reveal.line = sidebar::Reveal::project(project);
                    reveal.item = item;
                    reveal.heading_item = None;
                }
                (None, None) if reveal.waits.is_some_and(|w| w > std::time::Instant::now()) => {
                    awaiting = true;
                }
                (None, None) => {
                    if let sidebar::RevealTarget::Project(project) = &reveal.line.target {
                        reveal_failed = Some(project.clone());
                    }
                    self.reveal = None;
                }
            }
        }
        let now_ms = sidebar::now_ms();
        let wake = (focus.shown_agents())
            .chain(focus.shown_snoozed().map(|(_, a)| a))
            .filter_map(|a| sidebar::clock::next_change(a, now_ms))
            .chain(
                (inputs.ops.values())
                    .filter_map(|op| op.merge.as_ref())
                    .filter_map(|m| m.next_change(now_ms)),
            )
            .chain((inputs.landed.values()).filter_map(|c| c.next_change(now_ms, inputs.still)))
            .fold(now_ms + CLOCK.as_millis() as i64, i64::min);
        let peek = shell.peek.read(cx);
        let hooks = peek::Hooks {
            peek: shell.peek.downgrade(),
            shown: peek.shown().map(|(session, preview)| peek::Shown {
                session,
                preview: preview.clone(),
                branch: peek::branch(focus, session),
                memory: inputs.peek_memory.clone(),
                sender: shell.prompt_sender(preview, cx),
            }),
            worktree: shell.worktree_hover.downgrade(),
            carded: {
                let shell = self.shell.clone();
                Rc::new(move |worktree, cx| {
                    (shell.upgrade()).is_some_and(|s| s.read(cx).worktree_carded(worktree, cx))
                })
            },
            worker_carded: {
                let shell = self.shell.clone();
                Rc::new(move |session, cx| {
                    (shell.upgrade()).is_some_and(|s| s.read(cx).worker_carded(session, cx))
                })
            },
        };
        let this = self.shell.clone();
        let took_row = self.took_row.clone();
        let on_event: sidebar::OnEvent = Rc::new(move |event, window, cx| {
            if this
                .upgrade()
                .is_none_or(|s| s.read(cx).launch_holds() && !event.works_at_rest())
            {
                return;
            }
            if event.takes_row() {
                took_row.set(true);
            }
            let _ = this.update(cx, |this, cx| match event {
                sidebar::SidebarEvent::OpenProject => this.open_project(window, cx),
                sidebar::SidebarEvent::SelectProject(project) => this.project_clicked(project, cx),
                // Run as ⌘K is, so the same states hold it back.
                sidebar::SidebarEvent::Search => this.run(crate::prefix::Cmd::Search, window, cx),
                sidebar::SidebarEvent::History => this.open_history(window, cx),
                sidebar::SidebarEvent::Settings => this.open_settings(window, cx),
                sidebar::SidebarEvent::OpenChanges(worktree, scope) => {
                    this.open_changes_at(worktree, scope, window, cx)
                }
                sidebar::SidebarEvent::ToggleProfileSwitcher => this.toggle_switcher(window, cx),
                sidebar::SidebarEvent::OpenGithub(project, at) => {
                    this.open_github(project, at, window, cx)
                }
                sidebar::SidebarEvent::HideSidebar => this.set_sidebar_hidden(true, window, cx),
                sidebar::SidebarEvent::Mention(session) => {
                    this.insert_mention(chasm_model::session_mention(session), window, cx)
                }
                sidebar::SidebarEvent::MentionWorktree(worktree) => {
                    if let Some((project, group)) = this.model.worktree(&worktree) {
                        let mention = chasm_model::WorktreeMention {
                            project: project.name.clone(),
                            branch: (!group.detached).then(|| group.label.clone()),
                            path: worktree.path,
                        };
                        this.insert_mention(mention.text(), window, cx);
                    }
                }
                event => this.sidebar_event(event, cx),
            });
        });
        let rows = Rows {
            listing: listed.listing.clone(),
            items: listed.items.clone(),
            hooks,
            on_event: on_event.clone(),
            now_ms,
            idle_stop: cx.try_global().copied().unwrap_or_default(),
            inputs: inputs.clone(),
            reveal: self.reveal.as_ref().map(|r| r.line.clone()),
            handover: self.handover.clone(),
        };
        let list = sidebar::list_style(list(self.list.clone(), move |ix, window, _| {
            rows.row(ix, window)
        }));
        // A project, a worktree or a tab dragged near the list's top or
        // bottom scrolls it.
        let scroll = |list: &ListState| {
            let list = list.clone();
            move |at: gpui::Point<gpui::Pixels>, bounds: gpui::Bounds<gpui::Pixels>| {
                if !bounds.contains(&at) {
                    return false;
                }
                let step = if at.y < bounds.top() + px(DRAG_EDGE) {
                    -DRAG_STEP
                } else if at.y > bounds.bottom() - px(DRAG_EDGE) {
                    DRAG_STEP
                } else {
                    return false;
                };
                list.scroll_by(px(step));
                true
            }
        };
        let (projects, worktrees, tabs) =
            (scroll(&self.list), scroll(&self.list), scroll(&self.list));
        let hold = self.shell.clone();
        let list = div()
            .id("sidebar-rows")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            // Sorted by activity, rows stay put under the pointer.
            .on_hover(move |hovered, _, cx| {
                let _ = hold.update(cx, |shell, cx| shell.hold_sidebar_order(*hovered, cx));
            })
            .on_drag_move(cx.listener(
                move |_, event: &gpui::DragMoveEvent<sidebar::ProjectDrag>, _, cx| {
                    if projects(event.event.position, event.bounds) {
                        cx.notify();
                    }
                },
            ))
            .on_drag_move(cx.listener(
                move |_, event: &gpui::DragMoveEvent<sidebar::WorktreeDrag>, _, cx| {
                    if worktrees(event.event.position, event.bounds) {
                        cx.notify();
                    }
                },
            ))
            .on_drag_move(cx.listener(
                move |_, event: &gpui::DragMoveEvent<sidebar::TabDrag>, _, cx| {
                    if tabs(event.event.position, event.bounds) {
                        cx.notify();
                    }
                },
            ))
            .child(list);
        let rest = shell.sidebar_rest(cx);
        let list = match rest.of_rows().rests() {
            true => (rest.of_rows()).wrap(div().flex_1().min_h_0().flex().flex_col().child(list)),
            false => list.into_any_element(),
        };
        let top = sidebar::TopRow {
            controls: inputs.controls,
            drag: &shell.drag,
            can_act: inputs.can_act,
            profile: inputs.profile.as_ref(),
        };
        let toast = Shell::undo_toast(&self.shell, inputs.actions.undo.as_ref(), cx);
        let sidebar = sidebar::render(
            focus,
            &top,
            list,
            toast,
            on_event,
            inputs.width,
            inputs.order.sort,
            rest,
            cx,
        )
        // The rest of a double click on a button that takes its row away
        // would land on whatever moved under the pointer.
        .capture_any_mouse_down({
            let took_row = self.took_row.clone();
            move |event, _, cx| {
                if event.click_count < 2 {
                    took_row.set(false);
                } else if took_row.get() {
                    cx.stop_propagation();
                }
            }
        })
        .child(chasm_ui::scroll_edges::scroll_edges(
            "shell-sidebar-view-edges",
            &self.list,
        ));
        // After the list, so its rows are laid out where they are drawn.
        let sidebar = sidebar.when(self.reveal.is_some() && !awaiting, |sidebar| {
            let this = cx.entity().downgrade();
            let scroll = move |_, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.scroll_to_revealed(window, cx));
            };
            sidebar.child(gpui::canvas(scroll, |_, _, _, _| {}).absolute().size_0())
        });
        let sidebar =
            spin_scope(self.scope, crate::titlebar::fit_corners(sidebar)).into_any_element();
        if let Some(project) = reveal_failed {
            let shell = self.shell.clone();
            cx.defer_in(window, move |_, _, cx| {
                let _ = shell.update(cx, |shell, _| shell.project_rename_reveal_failed(&project));
            });
        }
        self.wake_at(wake, now_ms, window, cx);
        sidebar
    }
}

impl SidebarView {
    /// Redraws at `at_ms`, when a time it shows next changes, unless that
    /// redraw is already due. A hidden window skips it, and redraws when
    /// it shows again.
    fn wake_at(&mut self, at_ms: i64, now_ms: i64, window: &mut Window, cx: &mut Context<Self>) {
        // A wake already due by `at_ms` redraws in time, and the render it
        // brings asks again.
        if (self.wake.as_ref()).is_some_and(|(due, _)| *due > now_ms && *due <= at_ms) {
            return;
        }
        let delay = Duration::from_millis((at_ms - now_ms).max(0) as u64);
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.wake = None;
                if crate::dev_control::shown(window) {
                    cx.notify();
                    // The shell draws the cards of headings and nested
                    // workers, whose merge has a clock too.
                    let _ = this.shell.update(cx, |shell, cx| {
                        if shell.merge_carded(cx) {
                            cx.notify();
                        }
                    });
                }
            });
        });
        self.wake = Some((at_ms, task));
    }
}

/// What the list's rows draw from, as of the sidebar's last render.
struct Rows {
    listing: Rc<Listing>,
    items: Rc<Vec<Item>>,
    hooks: peek::Hooks,
    on_event: sidebar::OnEvent,
    now_ms: i64,
    idle_stop: sidebar::IdleStop,
    inputs: SidebarInputs,
    reveal: Option<sidebar::Reveal>,
    handover: Option<Rc<Handover>>,
}

impl Rows {
    fn row(&self, ix: usize, window: &Window) -> AnyElement {
        #[cfg(test)]
        tests::ROWS.with(|n| n.set(n.get() + 1));
        let Some(&item) = self.items.get(ix) else {
            return div().into_any_element();
        };
        let focus = self.listing.borrow_dependent();
        let inputs = &self.inputs;
        let mark = |id: TerminalId| {
            (inputs.marks.binary_search_by_key(&id, |&(id, _)| id))
                .map_or(Mark::None, |k| inputs.marks[k].1)
        };
        let menu_ctx = |id: SessionId| inputs.actions.menu_ctx(id, inputs.can_act);
        let done = (self.handover.as_ref())
            .map_or(1., |h| super::dimmed::since(h.at, super::dimmed::BRIGHTEN));
        let swap = self.handover.as_ref().map(|h| sidebar::Swap {
            done,
            before: h.before.borrow_dependent(),
            was: &h.was,
            is: &h.is,
        });
        let props = sidebar::Props {
            host: crate::hosts::HostId::Local,
            offline: false,
            frozen_ms: None,
            cold_empty_message: None,
            in_host_section: false,
            loaded: inputs.loaded,
            selected: inputs.selected,
            chosen: &inputs.chosen,
            chosen_worktrees: &inputs.chosen_worktrees,
            worktree: inputs.worktree.as_ref(),
            can_act: inputs.can_act,
            lists_current: inputs.lists_current,
            mark: &mark,
            menu_ctx: &menu_ctx,
            peek: &self.hooks,
            width: inputs.width,
            idle_stop: self.idle_stop,
            chips: &inputs.chips,
            ports: &inputs.ports,
            server: inputs.server.as_ref(),
            strays: &inputs.strays,
            open_key: inputs.open_key.as_deref(),
            reveal: self.reveal.as_ref(),
            drop: inputs.drop.as_ref(),
            worktree_drop: inputs.worktree_drop.as_ref(),
            tab_drop: inputs.tab_drop.as_ref(),
            ops: &inputs.ops,
            landed: &inputs.landed,
            devices: &inputs.devices,
            still: inputs.still,
            by_activity: inputs.order.sort == SidebarSort::Activity,
            icons: inputs.icons.as_ref(),
            hide_chevrons: inputs.hide_chevrons,
            compact: inputs.compact,
            renaming: inputs.renaming.as_ref(),
            github_open: inputs.github_open.as_ref(),
            swap: swap.as_ref(),
            tone: match inputs.ghost {
                true => sidebar::Tone::STALE,
                false => sidebar::Tone(done),
            },
            shortcut_offset: 0,
        };
        let draw = |focus, item| {
            sidebar::item(
                focus,
                item,
                &props,
                self.on_event.clone(),
                self.now_ms,
                window,
            )
        };
        let row = draw(focus, item);
        let Some(handover) = &self.handover else {
            return row;
        };
        let last = ix + 1 == self.items.len();
        let left = |at: usize| {
            (handover.gone.iter().filter(move |(next, ..)| *next == at)).map(|(_, item, height)| {
                gpui::div()
                    .w_full()
                    .h(*height * (1. - done))
                    .overflow_hidden()
                    .opacity(1. - done)
                    .child(draw(handover.before.borrow_dependent(), *item))
            })
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .children(left(ix))
            .child(match handover.new.contains(&ix) {
                true => div().w_full().opacity(done).child(row).into_any_element(),
                false => row,
            })
            .when(last, |d| d.children(left(ix + 1)))
            .into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use chasm_core::channel::{Channel, ChannelPaths};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::sync::SyncHub;

    thread_local! {
        /// How many times a sidebar rendered on this thread.
        pub static RENDERS: Cell<usize> = const { Cell::new(0) };
        /// How many times a sidebar found what it lists on this thread.
        pub static LISTINGS: Cell<usize> = const { Cell::new(0) };
        /// How many of its list's rows a sidebar built on this thread.
        pub static ROWS: Cell<usize> = const { Cell::new(0) };
    }

    pub fn renders() -> usize {
        RENDERS.with(Cell::get)
    }

    /// A shell in a window of its own, with no chasmd.
    /// A window past its launch, which fades things in on the real clock.
    pub(crate) fn mount(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount_launching(cx);
        shell.update(cx, |shell, cx| shell.end_launch_for_test(cx));
        cx.run_until_parked();
        (shell, cx)
    }

    /// A window as it opens.
    pub(in crate::shell) fn mount_launching(
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            crate::chat::composer::init(cx);
            SyncHub::init_offline(cx);
            Actions::init(cx);
        });
        let channel = Channel::parse("test").unwrap();
        let paths = ChannelPaths::new(channel, Path::new("/nonexistent"), 0);
        let (root, cx) =
            cx.add_window_view(|window, cx| super::super::Root::new(paths, window, cx));
        cx.run_until_parked();
        let shell = cx.update(|_, cx| root.read(cx).shell().clone());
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
                    attachments: Vec::new(),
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

    #[gpui::test]
    fn the_status_bar_draws_only_when_what_it_shows_changes(cx: &mut TestAppContext) {
        use chasm_model::{PlanSpan, PlanUsage, PlanWindow};
        use chasm_protocol::{DaemonPhase, DaemonRow, HarnessUsage, Row, Topic};

        use crate::status_bar::tests::RENDERS as BAR;
        let daemon = |used_pct| {
            Row::Daemon(DaemonRow {
                profiles: Vec::new(),
                phase: DaemonPhase::Ready {},
                harnesses: Vec::new(),
                usage: vec![HarnessUsage {
                    harness: chasm_model::Harness::Claude,
                    usage: PlanUsage {
                        at_ms: crate::sidebar::now_ms(),
                        windows: vec![PlanWindow {
                            span: PlanSpan::FiveHours,
                            used_pct,
                            resets_at_ms: None,
                            group: None,
                        }],
                    },
                    account: None,
                }],
                plugin_problem: None,
                disk_full: false,
            })
        };
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let mut listed = rows(2, 0);
        listed.push(daemon(40));
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(handle, true, 0, listed), cx)
        });
        cx.run_until_parked();
        let drawn = |cx: &mut VisualTestContext| {
            let rev = shell.read_with(cx, |shell, _| shell.sidebar_rev);
            (rev, BAR.with(Cell::get))
        };
        let before = drawn(cx);
        assert!(before.1 > 0, "the bar never drew");

        // The shell draws again for its own reasons.
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(drawn(cx), before, "the bar drew for the shell");

        // Only the plan's usage changes: the bar draws, the sidebar not.
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(handle, false, 1, vec![daemon(55)]), cx)
        });
        cx.run_until_parked();
        let after = drawn(cx);
        assert_eq!(after.0, before.0, "the usage drew the sidebar");
        assert!(after.1 > before.1, "the bar didn't draw the usage");
        let meter = shell.read_with(cx, |shell, cx| {
            shell.status_bar.read(cx).state().meters[0].used_pct
        });
        assert_eq!(meter, 55);
    }

    #[gpui::test]
    fn the_text_size_follows_the_config_and_the_gestures(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{AppConfig, ServerMsg, SubId, Topic, TopicSnapshot};

        use crate::shell::{TextLarger, TextReset, TextSmaller};
        cx.update(chasm_ui::theme::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
        let snapshot = |seq: u64, display: &str, text_size: u8| {
            let body = TopicSnapshot::Workspace {
                sidebar_projects: Vec::new(),
                profile: None,
                ui_state: None,
                display: Some(display.to_owned()),
                config: Some(Box::new(AppConfig {
                    custom_themes: Vec::new(),
                    path: "/c.yaml".into(),
                    editor: Default::default(),
                    theme: Default::default(),
                    light_theme: chasm_config::Ui::DEFAULT_LIGHT_THEME,
                    dark_theme: chasm_config::Ui::DEFAULT_DARK_THEME,
                    text_size,
                    cursor_blink: false,
                    option_as_meta: false,
                    copy_on_select: true,
                    padding_color: Default::default(),
                    status_bar: Default::default(),
                    usage_meters: Default::default(),
                    project_icons: true,
                    project_icon_size: chasm_config::Ui::DEFAULT_PROJECT_ICON_SIZE,
                    spinner: Default::default(),
                    spinner_color: Default::default(),
                    inactive_pane_opacity: chasm_config::Ui::DEFAULT_INACTIVE_PANE_OPACITY,
                    ghostty: None,
                    terminal_font: Default::default(),
                    interaction: Default::default(),
                    idle_stop_secs: None,
                    outside_processes: Default::default(),
                    github_issue_actions: Default::default(),
                    github_pr_actions: Default::default(),
                    sidebar_sort: Default::default(),
                    hide_project_chevrons: false,
                    compact_worktrees: false,
                    keep_running: false,
                    banners: Default::default(),
                    notification_sounds: Default::default(),
                    default_modes: Default::default(),
                    hide_older_codex_models: false,
                    hide_older_claude_models: false,
                    agent_order: None,
                    diagnostics: Vec::new(),
                    settings: Vec::new(),
                })),
                rows: Vec::new(),
            };
            let sub = SubId(2);
            vec![
                Event::Resubscribed {
                    handle: workspace,
                    sub,
                },
                Event::Topic {
                    handle: workspace,
                    msg: ServerMsg::Snapshot { sub, seq, body },
                },
            ]
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows(1, 0)), cx);
            hub.apply_events(snapshot(0, r#"{"text_size_offset":2}"#, 16), cx);
        });
        cx.run_until_parked();
        // `ui.text_size` 16 and two steps up: 18 px, the rem in step.
        let shown = |cx: &mut VisualTestContext| {
            let size = shell.read_with(cx, |shell, _| shell.text_size);
            let rem = cx.update(|window, _| window.rem_size());
            (size.size(), rem)
        };
        assert_eq!(shown(cx), (18, gpui::px(16. * 18. / 14.)));

        // ⌘= stores the new offset beside the rest of the blob and says
        // the size; the sidebar draws again at it.
        let drawn = renders();
        cx.dispatch_action(TextLarger);
        cx.run_until_parked();
        assert_eq!(shown(cx), (19, gpui::px(16. * 19. / 14.)));
        assert!(renders() > drawn, "the sidebar didn't draw at the new size");
        let (offset, hint, sent) = shell.read_with(cx, |shell, _| {
            let hint = shell.hint.as_ref().map(|(text, _)| text.to_string());
            (shell.text_size.offset, hint, shell.display_sent.is_some())
        });
        assert_eq!(
            (offset, hint.as_deref(), sent),
            (3, Some("Text size 136%"), true)
        );

        // Another reading of the file moves the size with it; ⌘0 goes
        // back to the file's size, ⌘- below it.
        hub.update(cx, |hub, cx| {
            hub.apply_events(snapshot(1, r#"{"text_size_offset":3}"#, 12), cx);
        });
        cx.run_until_parked();
        assert_eq!(shown(cx).0, 15);
        cx.dispatch_action(TextReset);
        cx.run_until_parked();
        assert_eq!(shown(cx).0, 12);
        cx.dispatch_action(TextSmaller);
        cx.dispatch_action(TextSmaller);
        cx.dispatch_action(TextSmaller);
        cx.run_until_parked();
        let (size, hint) = shell.read_with(cx, |shell, _| {
            let hint = shell.hint.as_ref().map(|(text, _)| text.to_string());
            (shell.text_size, hint)
        });
        assert_eq!((size.size(), size.offset), (11, -1));
        assert_eq!(hint.as_deref(), Some("Text size 79%, the smallest"));
    }

    #[gpui::test]
    fn the_inactive_pane_opacity_follows_the_config(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{AppConfig, ServerMsg, SubId, Topic, TopicSnapshot};

        use crate::style::InactivePaneOpacity;
        cx.update(chasm_ui::theme::init);
        let (_shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
        let snapshot = |seq: u64, inactive_pane_opacity: f32| {
            let body = TopicSnapshot::Workspace {
                sidebar_projects: Vec::new(),
                profile: None,
                ui_state: None,
                display: None,
                config: Some(Box::new(AppConfig {
                    custom_themes: Vec::new(),
                    path: "/c.yaml".into(),
                    editor: Default::default(),
                    theme: Default::default(),
                    light_theme: chasm_config::Ui::DEFAULT_LIGHT_THEME,
                    dark_theme: chasm_config::Ui::DEFAULT_DARK_THEME,
                    text_size: 14,
                    cursor_blink: false,
                    option_as_meta: false,
                    copy_on_select: true,
                    padding_color: Default::default(),
                    status_bar: Default::default(),
                    usage_meters: Default::default(),
                    project_icons: true,
                    project_icon_size: chasm_config::Ui::DEFAULT_PROJECT_ICON_SIZE,
                    spinner: Default::default(),
                    spinner_color: Default::default(),
                    inactive_pane_opacity,
                    ghostty: None,
                    terminal_font: Default::default(),
                    interaction: Default::default(),
                    idle_stop_secs: None,
                    outside_processes: Default::default(),
                    github_issue_actions: Default::default(),
                    github_pr_actions: Default::default(),
                    sidebar_sort: Default::default(),
                    hide_project_chevrons: false,
                    compact_worktrees: false,
                    keep_running: false,
                    banners: Default::default(),
                    notification_sounds: Default::default(),
                    default_modes: Default::default(),
                    hide_older_codex_models: false,
                    hide_older_claude_models: false,
                    agent_order: None,
                    diagnostics: Vec::new(),
                    settings: Vec::new(),
                })),
                rows: Vec::new(),
            };
            let sub = SubId(2);
            vec![
                Event::Resubscribed {
                    handle: workspace,
                    sub,
                },
                Event::Topic {
                    handle: workspace,
                    msg: ServerMsg::Snapshot { sub, seq, body },
                },
            ]
        };
        let unselected =
            |cx: &mut VisualTestContext| cx.update(|_, cx| InactivePaneOpacity::of(true, cx));
        let selected =
            |cx: &mut VisualTestContext| cx.update(|_, cx| InactivePaneOpacity::of(false, cx));
        assert_eq!(unselected(cx), 0.62);
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows(1, 0)), cx);
            hub.apply_events(snapshot(0, 1.), cx);
        });
        cx.run_until_parked();
        assert_eq!((unselected(cx), selected(cx)), (1., 1.));
        // Another reading of the file takes effect without a restart.
        hub.update(cx, |hub, cx| hub.apply_events(snapshot(1, 0.4), cx));
        cx.run_until_parked();
        assert_eq!((unselected(cx), selected(cx)), (0.4, 1.));
    }

    #[gpui::test]
    fn the_text_size_is_the_same_in_every_profile(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};

        use crate::shell::TextReset;
        cx.update(chasm_ui::theme::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
        // The profile shown, its own folds, and the shared display state.
        let snapshot = |seq: u64, profile: &str, ui_state: &str| {
            let body = TopicSnapshot::Workspace {
                sidebar_projects: Vec::new(),
                profile: Some(profile.to_owned()),
                ui_state: Some(ui_state.to_owned()),
                display: Some(r#"{"text_size_offset":3,"terminal_size_offset":2}"#.into()),
                config: None,
                rows: Vec::new(),
            };
            let sub = SubId(2);
            vec![
                Event::Resubscribed {
                    handle: workspace,
                    sub,
                },
                Event::Topic {
                    handle: workspace,
                    msg: ServerMsg::Snapshot { sub, seq, body },
                },
            ]
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows(1, 0)), cx);
            hub.apply_events(snapshot(0, "personal", r#"{"v":3}"#), cx);
        });
        cx.run_until_parked();
        let sizes = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, _| {
                (shell.text_size.offset, shell.terminal_size.offset)
            })
        };
        assert_eq!(sizes(cx), (3, 2));

        // Another profile shows, with a ui_state of its own; the sizes
        // stay.
        hub.update(cx, |hub, cx| {
            hub.apply_events(
                snapshot(1, "work", r#"{"v":3,"focus":{"focused":true}}"#),
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(sizes(cx), (3, 2));
        assert_eq!(
            cx.update(|_, cx| chasm_ui::theme::zoom(cx)),
            shell.read_with(cx, |shell, _| shell.text_size.scale())
        );

        // ⌘0 resets the one size, stored once for all the profiles.
        cx.dispatch_action(TextReset);
        cx.run_until_parked();
        assert_eq!(sizes(cx).0, 0);
        assert!(shell.read_with(cx, |shell, _| shell.display_sent.is_some()));
        assert!(shell.read_with(cx, |shell, _| !shell.ui_dirty && shell.ui_sent.is_none()));
    }

    #[gpui::test]
    fn the_agent_panes_width_is_read_and_stored_with_the_sizes(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};

        use crate::chat::PaneWidth;
        cx.update(chasm_ui::theme::init);
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
        let snapshot = |seq: u64, display: &str| {
            let body = TopicSnapshot::Workspace {
                sidebar_projects: Vec::new(),
                profile: None,
                ui_state: None,
                display: Some(display.to_owned()),
                config: None,
                rows: Vec::new(),
            };
            let sub = SubId(2);
            vec![
                Event::Resubscribed {
                    handle: workspace,
                    sub,
                },
                Event::Topic {
                    handle: workspace,
                    msg: ServerMsg::Snapshot { sub, seq, body },
                },
            ]
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows(1, 0)), cx);
            hub.apply_events(
                snapshot(0, r#"{"text_size_offset":1,"subagent_pane_width":640}"#),
                cx,
            );
        });
        cx.run_until_parked();
        let global = |cx: &mut VisualTestContext| cx.update(|_, cx| *cx.global::<PaneWidth>());
        assert_eq!(global(cx), PaneWidth(Some(640)));
        let sent =
            |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.display_sent.is_some());
        assert!(!sent(cx), "a width read isn't stored again");

        // A chat's drag stores the new width beside the sizes.
        cx.update(|_, cx| cx.set_global(PaneWidth(Some(900))));
        cx.run_until_parked();
        assert!(sent(cx));
        let kept = shell.read_with(cx, |shell, _| (shell.pane_width, shell.text_size.offset));
        assert_eq!(kept, (PaneWidth(Some(900)), 1));
        // Kept beside the sizes, and gone again at the default.
        let blob = PaneWidth(Some(900)).patch(Some(r#"{"text_size_offset":1}"#));
        assert_eq!(PaneWidth::parse(blob.as_deref()), PaneWidth(Some(900)));
        assert_eq!(crate::text_size::parse(blob.as_deref()), 1);
        let reset = PaneWidth(None).patch(blob.as_deref());
        assert_eq!(reset.as_deref(), Some(r#"{"text_size_offset":1}"#));
    }

    #[gpui::test]
    fn the_size_keys_move_the_focused_terminals_size_alone(cx: &mut TestAppContext) {
        use gpui::Focusable as _;
        cx.update(chasm_ui::theme::init);
        let (shell, cx) = mount(cx);
        let id = "00000000000000000000000001".parse().unwrap();
        shell.update_in(cx, |shell, window, cx| {
            shell.workspace_loaded = true;
            shell.mount(id, chasm_model::RunSeq(1), false, None, window, cx);
        });
        let font = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                (
                    chasm_terminal_view::TerminalFont::from_theme(cx).size,
                    chasm_ui::theme::zoom(cx),
                )
            })
        };
        let base = font(cx);
        // The actions the keys run; the pane isn't drawn, so a key press
        // has no path through it to the shell.
        let press = |cx: &mut VisualTestContext, larger: Option<bool>| {
            shell.update_in(cx, |shell, window, cx| shell.step_size(larger, window, cx));
        };

        // With a terminal focused, the keys size the terminal alone.
        // Not drawn, the terminal loses the focus with each frame.
        let press_in_terminal = |cx: &mut VisualTestContext, larger: Option<bool>| {
            shell.update_in(cx, |shell, window, cx| {
                let handle = shell.terminals[&id].pane.focus_handle(cx);
                window.focus(&handle, cx);
                shell.step_size(larger, window, cx);
            });
        };
        press_in_terminal(cx, Some(true));
        press_in_terminal(cx, Some(true));
        cx.run_until_parked();
        assert_eq!(font(cx), (base.0 + gpui::px(2.), base.1));
        let (text, terminal, hint) = shell.read_with(cx, |shell, _| {
            let hint = shell.hint.as_ref().map(|(text, _)| text.to_string());
            (shell.text_size.offset, shell.terminal_size.offset, hint)
        });
        assert_eq!((text, terminal), (0, 2));
        assert_eq!(hint.as_deref(), Some("Terminal size 14pt"));

        press_in_terminal(cx, Some(false));
        cx.run_until_parked();
        assert_eq!(font(cx), (base.0 + gpui::px(1.), base.1));
        press_in_terminal(cx, None);
        cx.run_until_parked();
        assert_eq!(font(cx), base);
        press_in_terminal(cx, Some(true));

        // Without one, they size the UI's text and leave terminals be.
        shell.update_in(cx, |shell, window, cx| {
            window.focus(&shell.focus, cx);
        });
        press(cx, Some(true));
        cx.run_until_parked();
        let (text, terminal) = shell.read_with(cx, |shell, _| {
            (shell.text_size.offset, shell.terminal_size.offset)
        });
        assert_eq!((text, terminal), (1, 1));
        assert_eq!(font(cx), (base.0 + gpui::px(1.), 15. / 14.));
    }

    #[gpui::test]
    fn focus_mode_is_kept_and_follows_the_worktree_in_view(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{ProjectId, Row, ServerMsg, SubId, Topic, TopicSnapshot, WorktreeRef};

        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
        // acme, and zeta: the same rows in another project and place.
        let q = ProjectId("q".into());
        let mut listed = rows(1, 0);
        listed.extend(rows(1, 0).into_iter().map(|row| {
            match row {
                Row::Project(p) => Row::Project(chasm_protocol::ProjectRow {
                    id: q.clone(),
                    name: "zeta".into(),
                    root: "/v/0".into(),
                    common_git_dir: Some("/v/0/.git".into()),
                    kind: Default::default(),
                    ..p
                }),
                Row::Worktree(w) => Row::Worktree(chasm_protocol::WorktreeRow {
                    project: q.clone(),
                    path: "/v/0".into(),
                    ..w
                }),
                Row::Session(s) => Row::Session(chasm_protocol::SessionSummary {
                    id: format!("01JEB6Q8Z3M4N5P6Q7R8S9T9{}", &s.id.to_string()[24..])
                        .parse()
                        .unwrap(),
                    project: Some(q.clone()),
                    cwd: "/v/0".into(),
                    ..s
                }),
                r => r,
            }
        }));
        let sub = SubId(2);
        let body = TopicSnapshot::Workspace {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: Some(r#"{"v":3,"focus":{"focused":true}}"#.into()),
            display: None,
            config: None,
            rows: Vec::new(),
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, listed), cx);
            hub.apply_events(
                vec![
                    Event::Resubscribed {
                        handle: workspace,
                        sub,
                    },
                    Event::Topic {
                        handle: workspace,
                        msg: ServerMsg::Snapshot { sub, seq: 0, body },
                    },
                ],
                cx,
            );
        });
        cx.run_until_parked();
        let names = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, cx| {
                let focus = shell.focus_model(cx);
                let names: Vec<String> = (focus.projects.iter())
                    .map(|p| p.group.name.clone())
                    .collect();
                (focus.focused, names)
            })
        };
        let view = |shell: &mut Shell, project: &str, path: &str, cx: &mut Context<Shell>| {
            shell.worktree = Some(WorktreeRef {
                project: ProjectId(project.into()),
                path: path.into(),
            });
            cx.notify();
        };
        // Kept on, but with no project in view every one is listed.
        assert!(shell.read_with(cx, |shell, _| shell.folds.focused));
        assert_eq!(names(cx), (false, vec!["acme".into(), "zeta".into()]));
        shell.update(cx, |shell, cx| view(shell, "p", "/w/0", cx));
        assert_eq!(names(cx), (true, vec!["acme".into()]));
        // Another project in view takes the focus along.
        shell.update(cx, |shell, cx| view(shell, "q", "/v/0", cx));
        assert_eq!(names(cx), (true, vec!["zeta".into()]));

        // Toggling focus lists every project again, and stores it. A
        // hidden sidebar shows again for it.
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::ToggleSidebar));
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.sidebar_hidden));
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::ToggleFocus));
        cx.run_until_parked();
        let (focused, sent, hidden) = shell.read_with(cx, |shell, _| {
            (
                shell.folds.focused,
                shell.ui_sent.is_some(),
                shell.sidebar_hidden,
            )
        });
        assert_eq!((focused, sent, hidden), (false, true, false));
        assert_eq!(names(cx).1.len(), 2);
    }

    /// One project of `worktrees` worktrees with two agents each, the
    /// first `working` of them working.
    pub(in crate::shell) fn rows(worktrees: u16, working: u16) -> Vec<chasm_protocol::Row> {
        rows_of(worktrees, 2, working)
    }

    /// One project of `worktrees` worktrees with `agents` agents each,
    /// the first `working` of them working.
    fn rows_of(worktrees: u16, agents: u16, working: u16) -> Vec<chasm_protocol::Row> {
        use chasm_protocol::{ProjectRow, Row, SessionStatus, SessionSummary, WorktreeRow};
        let project = chasm_protocol::ProjectId("p".into());
        let mut rows = vec![Row::Project(ProjectRow {
            former: Vec::new(),
            worktrees_unread: false,
            muted: false,
            env_hint_hidden: false,
            images_unread: false,
            profile: None,
            id: project.clone(),
            name: "acme".into(),
            renamed: None,
            root: "/w/0".into(),
            common_git_dir: Some("/w/0/.git".into()),
            kind: Default::default(),
            last_harness: None,
            icon: None,
            images: Vec::new(),
            github: None,
        })];
        let mut n = 0;
        for w in 0..worktrees {
            let path = format!("/w/{w}");
            rows.push(Row::Worktree(WorktreeRow {
                project: project.clone(),
                path: path.clone(),
                branch: Some(format!("branch-{w:03}")),
                head: None,
                main: w == 0,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
                upstream: None,
            }));
            for _ in 0..agents {
                let status = if n < working {
                    SessionStatus::Working {}
                } else {
                    SessionStatus::Idle {}
                };
                rows.push(Row::Session(SessionSummary {
                    parent: None,
                    side_chat_of: None,
                    profile: String::new(),
                    harness: chasm_protocol::Harness::Claude,
                    approvals: Default::default(),
                    model: None,
                    mode: None,
                    effort: None,
                    defaults: None,
                    run_approvals: None,
                    id: format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap(),
                    cwd: path.clone(),
                    project: Some(project.clone()),
                    worktree: None,
                    title: Some(format!("agent {n}")),
                    status,
                    clock: None,
                    effective_attention: None,
                    disposition: None,
                    usage_limit: None,
                    unseen: false,
                    completed: false,
                    last_turn_failed: false,
                    draft_preview: None,
                    queued: 0,
                    armed: None,
                    unprompted: false,
                    background: None,
                    subagents: Vec::new(),
                    open_request: None,
                    open_request_ids: Vec::new(),
                    stop: None,
                    created_ms: i64::from(n),
                    last_activity_ms: 1000 + i64::from(n),
                }));
                n += 1;
            }
        }
        rows
    }

    /// Mounts a shell listing `rows`, and returns how many rows its
    /// sidebar lists.
    fn mount_listing(
        cx: &mut TestAppContext,
        rows: Vec<chasm_protocol::Row>,
    ) -> (Entity<Shell>, &mut VisualTestContext, usize) {
        let (shell, cx) = mount(cx);
        shell.update(cx, |shell, cx| {
            let model = SidebarModel::build_placed(rows.iter());
            shell.model = Rc::new(model);
            shell.loaded = true;
            shell.sidebar_rev += 1;
            cx.notify();
        });
        cx.run_until_parked();
        let listed = cx.update(|_, cx| {
            let sidebar = shell.read(cx).sidebar.as_ref().unwrap().0.clone();
            sidebar.read(cx).listed.as_ref().unwrap().keys.len()
        });
        (shell, cx, listed)
    }

    fn rows_built() -> usize {
        ROWS.with(Cell::get)
    }

    fn listings() -> usize {
        LISTINGS.with(Cell::get)
    }

    #[gpui::test]
    fn selecting_a_former_checkout_line_opens_the_session_by_itself(cx: &mut TestAppContext) {
        use chasm_protocol::layout::{Binding, LayoutRev, WorktreeLayout};
        use chasm_protocol::{ProjectId, Row, Topic};

        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let mut rows = rows_of(1, 1, 0);
        let Row::Session(s) = &mut rows[2] else {
            unreachable!()
        };
        s.project = None;
        s.cwd = "/gone".into();
        let mut layout = WorktreeLayout::new(
            WorktreeRef {
                project: ProjectId("p".into()),
                path: s.cwd.clone(),
            },
            LayoutRev(1),
        );
        let key = "00000000000000000000000001";
        layout
            .open_window(
                key.parse().unwrap(),
                key.parse().unwrap(),
                Binding::Agent { session: s.id },
                None,
                true,
            )
            .unwrap();
        let session = s.id;
        let Row::Project(p) = &mut rows[0] else {
            unreachable!()
        };
        p.former.push(chasm_protocol::FormerCheckout {
            path: "/gone".into(),
            branch: Some("worktree-diff".into()),
            removed: true,
            available: false,
            can_recreate: true,
            snapshot: None,
            sessions: vec![session],
        });
        let mut restored = rows.clone();
        let Row::Project(p) = &mut restored[0] else {
            unreachable!()
        };
        p.former.clear();
        let w = layout.worktree.clone();
        let Row::Session(s) = &mut restored[2] else {
            unreachable!()
        };
        s.project = Some(w.project.clone());
        s.worktree = Some(w.clone());
        let mut tree = restored[1].clone();
        let Row::Worktree(t) = &mut tree else {
            unreachable!()
        };
        t.main = false;
        t.path = w.path;
        t.branch = Some("worktree-diff".into());
        restored.push(tree);
        let workspace =
            crate::shell::tests::workspace_events(cx, 0, vec![Row::WorktreeLayout(layout)]);
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, true, 0, rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            let pick = shell.focus_model(cx).numbered(1).unwrap();
            assert_eq!(pick, agent(0));
            shell.show(pick, cx);
            assert_eq!(shell.loose, Some(pick));
            assert_eq!(
                shell.former_checkout().unwrap().1.branch.as_deref(),
                Some("worktree-diff")
            );
            assert!(shell.checkout_notice(cx).is_some());
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| assert_eq!(shell.selected(), Some(agent(0))));
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::Index {}).unwrap();
            hub.apply_events(index_events(handle, false, 1, restored), cx);
        });
        cx.run_until_parked();
        crate::shell::tests::serve_chats(cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.loose.is_none());
            assert!(shell.former_checkout().is_none());
        });
    }

    #[gpui::test]
    fn the_sidebar_builds_only_the_rows_in_view(cx: &mut TestAppContext) {
        let before = rows_built();
        let (_, cx, listed) = mount_listing(cx, rows(150, 0));
        let built = rows_built() - before;
        assert!(listed > 150, "the sidebar lists {listed} rows");
        assert!(built > 0, "the sidebar built no rows");
        assert!(
            built < listed / 3,
            "the sidebar built {built} of its {listed} rows"
        );

        // Each scroll builds the rows in view, from what it already
        // lists.
        let (rows, listed_before) = (rows_built(), listings());
        for _ in 0..5 {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(100.), px(300.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-200.))),
                ..Default::default()
            });
            cx.run_until_parked();
        }
        let built = (rows_built() - rows) / 5;
        assert!(built > 0, "scrolling built no rows");
        assert!(
            built < listed / 4,
            "a scroll built {built} of its {listed} rows"
        );
        assert_eq!(listings(), listed_before, "scrolling listed the rows again");
    }

    fn scroll(cx: &mut VisualTestContext, dy: f32) {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(100.), px(300.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// The key of the row at the sidebar's top, and how far into it.
    fn top(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (ItemKey, gpui::Pixels) {
        cx.update(|_, cx| {
            let sidebar = shell.read(cx).sidebar.as_ref().unwrap().0.clone();
            let sidebar = sidebar.read(cx);
            let top = sidebar.list.logical_scroll_top();
            let keys = &sidebar.listed.as_ref().unwrap().keys;
            (keys[top.item_ix].clone(), top.offset_in_item)
        })
    }

    fn agent(n: u16) -> Selection {
        Selection::Agent(format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap())
    }

    /// Reveals the line of `selection` as a keyboard step does, and
    /// returns where it is then drawn and where the list shows.
    fn reveal(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        selection: Selection,
    ) -> (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>) {
        shell.update(cx, |shell, cx| shell.reveal_line(selection, cx));
        cx.run_until_parked();
        // Its frames, which tests draw only when asked.
        while cx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
            cx.run_until_parked();
        }
        // Revealed again, it is already in view: the line marks where
        // it is drawn, and the list doesn't move.
        let sidebar = cx.update(|_, cx| shell.read(cx).sidebar.as_ref().unwrap().0.clone());
        let probe = sidebar::Reveal::new(selection);
        sidebar.update(cx, |sidebar, cx| {
            sidebar.reveal = Some(Revealing {
                line: probe.clone(),
                item: 0,
                heading_item: None,
                tries: REVEAL_TRIES,
                waits: None,
            });
            cx.notify();
        });
        cx.run_until_parked();
        let line = probe.placed.get().expect("the line is drawn");
        let view = sidebar.read_with(cx, |sidebar, _| sidebar.list.viewport_bounds());
        assert_eq!(
            sidebar::reveal_distance(line, view),
            px(0.),
            "{line:?} {view:?}"
        );
        (line, view)
    }

    #[gpui::test]
    fn a_keyboard_step_scrolls_just_far_enough_to_show_its_line(cx: &mut TestAppContext) {
        // One card taller than the sidebar.
        let (shell, cx, listed) = mount_listing(cx, rows_of(1, 80, 0));
        assert!(listed < 5, "the sidebar lists {listed} rows");
        let (line, view) = reveal(&shell, cx, agent(60));
        assert!(view.bottom() - line.bottom() < px(1.), "{line:?} {view:?}");
        let (line, view) = reveal(&shell, cx, agent(3));
        assert!(line.top() - view.top() < px(1.), "{line:?} {view:?}");
    }

    #[gpui::test]
    fn a_keyboard_step_reaches_a_card_not_yet_drawn(cx: &mut TestAppContext) {
        let (shell, cx, _) = mount_listing(cx, rows(150, 0));
        let before = top(&shell, cx);
        reveal(&shell, cx, agent(250));
        assert_ne!(top(&shell, cx), before);
        reveal(&shell, cx, agent(0));
    }

    #[gpui::test]
    fn one_long_scroll_reaches_rows_not_yet_laid_out(cx: &mut TestAppContext) {
        let (shell, cx, _) = mount_listing(cx, rows(150, 0));
        scroll(cx, -5000.);
        let ix = cx.update(|_, cx| {
            let sidebar = shell.read(cx).sidebar.as_ref().unwrap().0.clone();
            sidebar.read(cx).list.logical_scroll_top().item_ix
        });
        assert!(ix > 30, "a long scroll stopped at row {ix}");
    }

    #[gpui::test]
    fn rows_listed_above_and_below_keep_the_top_row_in_place(cx: &mut TestAppContext) {
        let mut listed = rows(150, 0);
        let (shell, cx, _) = mount_listing(cx, listed.clone());
        scroll(cx, -2000.);
        scroll(cx, -10.);
        let before = top(&shell, cx);
        assert!(
            matches!(before.0, ItemKey::Card(_)),
            "scrolled to {:?}",
            before.0
        );

        // A worktree listed first and one listed last, each with an agent.
        let chasm_protocol::Row::Worktree(worktree) = listed[1].clone() else {
            panic!("the second row is no worktree");
        };
        let chasm_protocol::Row::Session(agent) = listed[2].clone() else {
            panic!("the third row is no agent");
        };
        for (n, path, branch) in [(900, "/w/a", "a-first"), (901, "/w/z", "zz-last")] {
            listed.push(chasm_protocol::Row::Worktree(chasm_protocol::WorktreeRow {
                path: path.into(),
                branch: Some(branch.into()),
                main: false,
                ..worktree.clone()
            }));
            listed.push(chasm_protocol::Row::Session(
                chasm_protocol::SessionSummary {
                    id: format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap(),
                    cwd: path.into(),
                    ..agent.clone()
                },
            ));
        }
        shell.update(cx, |shell, cx| {
            let model = SidebarModel::build_placed(listed.iter());
            shell.model = Rc::new(model);
            shell.sidebar_rev += 1;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(top(&shell, cx), before, "the top row moved");
    }

    /// `n` projects of `worktrees` worktrees with two agents each, the
    /// project ids `p0`, `p1`... in order.
    fn projects(n: u8, worktrees: u16) -> Vec<chasm_protocol::Row> {
        use chasm_protocol::Row;
        let mut all = Vec::new();
        for i in 0..n {
            let id = ProjectId(format!("p{i}"));
            let path = |p: &str| p.replacen("/w/", &format!("/w{i}/"), 1);
            for mut row in rows(worktrees, 0) {
                match &mut row {
                    Row::Project(p) => {
                        p.id = id.clone();
                        p.name = format!("project {i:02}");
                        p.root = path(&p.root);
                        p.common_git_dir = Some(format!("/w{i}/0/.git"));
                    }
                    Row::Worktree(w) => {
                        w.project = id.clone();
                        w.path = path(&w.path);
                    }
                    Row::Session(s) => {
                        let n = &s.id.to_string()[23..];
                        s.id = format!("01JEB6Q8Z3M4N5P6Q7R8S{i:02}{n}").parse().unwrap();
                        s.project = Some(id.clone());
                        s.cwd = path(&s.cwd);
                    }
                    _ => {}
                }
                all.push(row);
            }
        }
        all
    }

    /// Agent `n` of [`projects`]' project `p`.
    fn agent_of(p: u8, n: u16) -> Selection {
        Selection::Agent(
            format!("01JEB6Q8Z3M4N5P6Q7R8S{p:02}{n:03}")
                .parse()
                .unwrap(),
        )
    }

    fn draw_frames(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        while cx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
            cx.run_until_parked();
        }
    }

    fn sidebar_of(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<SidebarView> {
        cx.update(|_, cx| shell.read(cx).sidebar.as_ref().unwrap().0.clone())
    }

    /// Where `target` and `project`'s heading are drawn, and where the
    /// list shows, without moving it.
    fn drawn(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        target: sidebar::RevealTarget,
        project: &ProjectId,
    ) -> (
        Option<gpui::Bounds<gpui::Pixels>>,
        Option<gpui::Bounds<gpui::Pixels>>,
        gpui::Bounds<gpui::Pixels>,
    ) {
        let sidebar = sidebar_of(shell, cx);
        let probe = sidebar::Reveal::of(target).under(project.clone());
        sidebar.update(cx, |sidebar, cx| {
            sidebar.reveal = Some(Revealing {
                line: probe.clone(),
                item: 0,
                heading_item: None,
                tries: REVEAL_TRIES,
                waits: None,
            });
            cx.notify();
        });
        cx.run_until_parked();
        let heading = probe.heading.as_ref().unwrap().1.get();
        let view = sidebar.read_with(cx, |sidebar, _| sidebar.list.viewport_bounds());
        (probe.placed.get(), heading, view)
    }

    fn inside(row: gpui::Bounds<gpui::Pixels>, view: gpui::Bounds<gpui::Pixels>) -> bool {
        sidebar::reveal_distance(row, view) == px(0.)
    }

    #[gpui::test]
    fn switching_project_scrolls_just_far_enough_to_show_its_heading_and_line(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx, _) = mount_listing(cx, projects(12, 3));
        let last = ProjectId("p8".into());
        let before = top(&shell, cx);
        shell.update(cx, |shell, cx| shell.switch_project(last.clone(), cx));
        // With no visit, a switch goes to the project's latest agent.
        let target = sidebar::RevealTarget::Selection(agent_of(8, 5));
        draw_frames(cx);
        assert_ne!(top(&shell, cx), before, "the sidebar didn't scroll");
        let (line, heading, view) = drawn(&shell, cx, target.clone(), &last);
        let (line, heading) = (line.unwrap(), heading.unwrap());
        assert!(inside(heading, view), "{heading:?} {view:?}");
        assert!(inside(line, view), "{line:?} {view:?}");
        // From above, it stops as the project shows, at the bottom.
        assert!(heading.top() > view.center().y, "{heading:?} {view:?}");

        // Back at the first project, its heading shows again.
        let first = ProjectId("p0".into());
        shell.update(cx, |shell, cx| shell.switch_project(first.clone(), cx));
        let target = sidebar::RevealTarget::Selection(agent_of(0, 5));
        draw_frames(cx);
        let (line, heading, view) = drawn(&shell, cx, target, &first);
        let (line, heading) = (line.unwrap(), heading.unwrap());
        assert!(inside(line, view), "{line:?} {view:?}");
        assert!(inside(heading, view), "{heading:?} {view:?}");
        assert_eq!(top(&shell, cx).1, px(0.), "the list is scrolled into a row");

        // Switching to a project in view leaves the list where it is.
        let before = top(&shell, cx);
        shell.update(cx, |shell, cx| shell.switch_project(first.clone(), cx));
        draw_frames(cx);
        assert_eq!(top(&shell, cx), before);
    }

    #[gpui::test]
    fn switching_to_a_folded_project_shows_its_heading(cx: &mut TestAppContext) {
        let (shell, cx, _) = mount_listing(cx, projects(12, 3));
        let last = ProjectId("p11".into());
        shell.update(cx, |shell, cx| {
            shell.folds.toggle_fold(&last);
            shell.sidebar_rev += 1;
            cx.notify();
        });
        cx.run_until_parked();
        // Offline, the switch can't select a tab, which would unfold it.
        shell.update(cx, |shell, cx| shell.switch_project(last.clone(), cx));
        draw_frames(cx);
        let probe = sidebar::RevealTarget::Project(last.clone());
        let (heading, _, view) = drawn(&shell, cx, probe, &last);
        let heading = heading.expect("the heading is drawn");
        assert!(inside(heading, view), "{heading:?} {view:?}");
    }

    #[gpui::test]
    fn a_switch_reveal_waits_for_its_project_to_be_listed(cx: &mut TestAppContext) {
        let listed = projects(12, 3);
        let (shell, cx, _) = mount_listing(cx, listed[..listed.len() / 12 * 11].to_vec());
        let last = ProjectId("p11".into());
        let target = sidebar::RevealTarget::Selection(agent_of(11, 5));
        let before = top(&shell, cx);
        shell.update(cx, |shell, cx| {
            shell.reveal_in_project(sidebar::Reveal::of(target.clone()).under(last.clone()), cx)
        });
        draw_frames(cx);
        assert_eq!(top(&shell, cx), before, "the sidebar scrolled to nothing");

        // Listed now, it scrolls to it.
        shell.update(cx, |shell, cx| {
            shell.model = Rc::new(SidebarModel::build_placed(listed.iter()));
            shell.sidebar_rev += 1;
            cx.notify();
        });
        draw_frames(cx);
        let (line, heading, view) = drawn(&shell, cx, target, &last);
        assert!(inside(line.unwrap(), view), "{line:?} {view:?}");
        assert!(inside(heading.unwrap(), view), "{heading:?} {view:?}");
    }

    /// Where a second worktree's card, its header and its lines are
    /// drawn while it holds `agents` agents, beside a first that keeps
    /// the project listed.
    fn card_drawn(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        agents: u16,
    ) -> (
        gpui::Bounds<gpui::Pixels>,
        gpui::Bounds<gpui::Pixels>,
        Vec<gpui::Bounds<gpui::Pixels>>,
    ) {
        // Agents 3 to 5 are the second worktree's.
        let kept = |n: u16| n < 3 + agents;
        let rows: Vec<_> = (rows_of(2, 3, 0).into_iter())
            .filter(|row| match row {
                chasm_protocol::Row::Session(s) => kept(s.created_ms as u16),
                _ => true,
            })
            .collect();
        shell.update(cx, |shell, cx| {
            shell.model = Rc::new(SidebarModel::build_placed(rows.iter()));
            shell.sidebar_rev += 1;
            cx.notify();
        });
        draw_frames(cx);
        let card = cx
            .debug_bounds("worktree-card-/w/1")
            .expect("the card is drawn");
        let header = cx
            .debug_bounds("worktree-/w/1")
            .expect("the header is drawn");
        let mut lines: Vec<_> = (3..3 + agents)
            .map(|n| {
                let id = format!("agent-01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").leak();
                cx.debug_bounds(id).expect("the line is drawn")
            })
            .collect();
        lines.sort_by(|a, b| a.top().partial_cmp(&b.top()).unwrap());
        (card, header, lines)
    }

    #[gpui::test]
    fn a_card_pads_its_header_and_lines_alike_however_many_follow(cx: &mut TestAppContext) {
        let (shell, cx, _) = mount_listing(cx, rows_of(2, 3, 0));
        // Without agents its worktree is quiet: drawn in the open fold.
        shell.update(cx, |shell, _| {
            let id = shell.model.projects[0].id.clone();
            shell.folds.toggle_quiet(&id);
        });
        let (card, header, _) = card_drawn(&shell, cx, 0);
        let above = header.top() - card.top();
        // Alone, the header sits in the middle of its card.
        assert_eq!(
            card.bottom() - header.bottom(),
            above,
            "{card:?} {header:?}"
        );

        let (card, header, lines) = card_drawn(&shell, cx, 1);
        assert_eq!(header.top() - card.top(), above, "{card:?} {header:?}");
        let first = lines[0].top() - card.top();
        // As far from the card's bottom as from its sides.
        let side = lines[0].left() - card.left();
        assert_eq!(
            card.bottom() - lines[0].bottom(),
            side,
            "{card:?} {lines:?}"
        );
        let under_header = lines[0].top() - header.bottom();

        for agents in [2, 3] {
            let (card, header, lines) = card_drawn(&shell, cx, agents);
            assert_eq!(header.top() - card.top(), above, "{card:?} {header:?}");
            assert_eq!(lines[0].top() - card.top(), first, "{card:?} {lines:?}");
            let last = lines.last().unwrap();
            assert_eq!(card.bottom() - last.bottom(), side, "{card:?} {lines:?}");
            // As far from the header as from each other.
            for pair in lines.windows(2) {
                assert_eq!(pair[1].top() - pair[0].bottom(), under_header, "{lines:?}");
            }
        }
    }

    #[gpui::test]
    fn a_switch_to_a_worktree_shows_its_card_under_the_heading(cx: &mut TestAppContext) {
        let (shell, cx, _) = mount_listing(cx, projects(12, 3));
        let project = ProjectId("p8".into());
        let target = sidebar::RevealTarget::Worktree(WorktreeRef {
            project: project.clone(),
            path: "/w8/2".into(),
        });
        let reveal = sidebar::Reveal::of(target.clone()).under(project.clone());
        shell.update(cx, |shell, cx| shell.reveal_in_project(reveal, cx));
        draw_frames(cx);
        let (card, heading, view) = drawn(&shell, cx, target, &project);
        assert!(inside(card.unwrap(), view), "{card:?} {view:?}");
        assert!(inside(heading.unwrap(), view), "{heading:?} {view:?}");
    }

    #[gpui::test]
    fn a_hidden_sidebar_isnt_scrolled_by_a_switch(cx: &mut TestAppContext) {
        let (shell, cx, _) = mount_listing(cx, projects(12, 3));
        shell.update(cx, |shell, cx| {
            shell.sidebar_hidden = true;
            shell.switch_project(ProjectId("p11".into()), cx);
        });
        let reveal = sidebar_of(&shell, cx).read_with(cx, |sidebar, _| sidebar.reveal.is_some());
        assert!(!reveal, "a hidden sidebar would scroll once shown");
    }

    /// The Index's events, as chasmd sends them, for the view under
    /// `handle`: a snapshot of `rows` or a delta upserting them.
    pub(crate) fn index_events(
        handle: chasm_client::TopicHandle,
        snapshot: bool,
        seq: u64,
        rows: Vec<chasm_protocol::Row>,
    ) -> Vec<chasm_client::Event> {
        use chasm_client::{ConnState, Event};
        use chasm_protocol::{DaemonPhase, Op, ServerMsg, SubId, TopicSnapshot};
        let sub = SubId(1);
        if !snapshot {
            let ops = rows.into_iter().map(|r| Op::Upsert(Box::new(r))).collect();
            let msg = ServerMsg::Delta { sub, seq, ops };
            return vec![Event::Topic { handle, msg }];
        }
        let body = TopicSnapshot::Index { rows };
        vec![
            Event::State(ConnState::Connecting),
            Event::State(ConnState::Negotiating),
            Event::Welcome {
                instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                build_id: "b".into(),
                build_seq: 1,
                projection_epoch: 1,
                phase: DaemonPhase::Ready {},
                store_id: String::new(),
            },
            Event::State(ConnState::Synchronizing),
            Event::Resubscribed { handle, sub },
            Event::Topic {
                handle,
                msg: ServerMsg::Snapshot { sub, seq, body },
            },
            Event::State(ConnState::Ready),
        ]
    }

    #[gpui::test]
    fn live_updates_share_archived_rows_until_the_archive_or_placement_changes(
        cx: &mut TestAppContext,
    ) {
        use chasm_protocol::{Disposition, Row, Topic};
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let apply = |cx: &mut VisualTestContext, seq, rows| {
            hub.update(cx, |hub, cx| {
                hub.apply_events(index_events(handle, seq == 0, seq, rows), cx)
            });
            cx.run_until_parked();
            let model = shell.read_with(cx, |shell, _| shell.all.clone());
            // Compare every placement and activity time against a cold build.
            hub.read_with(cx, |hub, _| {
                assert_eq!(*model, SidebarModel::build(hub.index().unwrap().values()));
            });
            model
        };
        let mut listed = rows(1, 0);
        let Row::Session(live) = &mut listed[2] else {
            unreachable!()
        };
        live.worktree = Some(WorktreeRef {
            project: live.project.clone().unwrap(),
            path: live.cwd.clone(),
        });
        let mut live = live.clone();
        let Row::Session(old) = &mut listed[3] else {
            unreachable!()
        };
        old.worktree = live.worktree.clone();
        old.disposition = Some(Disposition::Archived { since_ms: 5000 });
        old.last_activity_ms = 4500;
        let mut old = old.clone();
        let mut tree = listed.remove(1);
        let first = apply(cx, 0, listed);
        assert!(first.agent(old.id).unwrap().worktree.is_none());
        let placed = apply(cx, 1, vec![tree.clone()]);
        assert_eq!(placed.agent(old.id).unwrap().worktree, old.worktree);

        live.last_activity_ms += 1;
        let Row::Worktree(w) = &mut tree else {
            unreachable!()
        };
        w.commits += 1;
        let updated = apply(cx, 2, vec![Row::Session(live.clone()), tree]);
        assert!(std::ptr::eq(
            placed.agent(old.id).unwrap(),
            updated.agent(old.id).unwrap()
        ));
        assert_eq!(updated.projects[0].worktrees[0].sessions_ms, Some(4500));

        old.title = Some("renamed".into());
        apply(cx, 3, vec![Row::Session(old.clone())]);
        old.disposition = None;
        let restored = apply(cx, 4, vec![Row::Session(old), Row::Session(live)]);
        assert_eq!(restored.agents().count(), 2);
        assert!(restored.archived.is_empty());
    }

    #[gpui::test]
    fn a_terminals_output_time_alone_draws_nothing(cx: &mut TestAppContext) {
        use chasm_protocol::{Row, TerminalKind, TerminalLifecycle, TerminalRow, Topic};
        let (shell, cx) = mount(cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let mut listed = rows(2, 0);
        let terminal = TerminalRow {
            id: "01JEB6Q8Z3M4N5P6Q7R8S9T101".parse().unwrap(),
            worktree: chasm_protocol::WorktreeRef {
                project: chasm_protocol::ProjectId("p".into()),
                path: "/w/0".into(),
            },
            kind: TerminalKind::Shell {},
            profile: None,
            run: chasm_model::RunSeq(1),
            lifecycle: TerminalLifecycle::Running {},
            title: None,
            cwd: None,
            foreground: Some("zsh".into()),
            created_ms: 0,
            last_activity_ms: 0,
            bell_seq: 0,
            last_command: None,
            command: None,
        };
        listed.push(Row::Terminal(terminal.clone()));
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(handle, true, 0, listed), cx)
        });
        cx.run_until_parked();
        let drawn = |cx: &mut VisualTestContext| {
            let rev = shell.read_with(cx, |shell, _| shell.sidebar_rev);
            (rev, renders(), super::super::tests::frames())
        };
        let before = drawn(cx);
        assert!(
            shell.read_with(cx, |shell, _| shell.model.shell(terminal.id).is_some()),
            "the shell isn't listed"
        );

        // Output moves its time on, every few seconds while it runs.
        for seq in 1..=3 {
            let busy = TerminalRow {
                last_activity_ms: 5_000 * seq as i64,
                ..terminal.clone()
            };
            hub.update(cx, |hub, cx| {
                hub.apply_events(
                    index_events(handle, false, seq, vec![Row::Terminal(busy)]),
                    cx,
                )
            });
            cx.run_until_parked();
        }
        assert_eq!(drawn(cx), before, "an output time drew the window");

        // A bell is shown.
        let rung = TerminalRow {
            bell_seq: 1,
            ..terminal.clone()
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(
                index_events(handle, false, 4, vec![Row::Terminal(rung)]),
                cx,
            )
        });
        cx.run_until_parked();
        let after = drawn(cx);
        assert!(after.0 > before.0, "the bell didn't reach the sidebar");
        assert!(after.2 > before.2, "the bell drew no frame");
    }

    #[gpui::test]
    fn spinner_repaints_draw_neither_the_sidebar_nor_the_pane(cx: &mut TestAppContext) {
        let (shell, cx, _) = mount_listing(cx, rows(4, 3));
        let layer = shell.read_with(cx, |shell, _| shell.sidebar.as_ref().unwrap().1.clone());
        let painted = crate::icons::tests::layer_paints();
        assert!(painted > 0, "the layer drew no spinner");
        let spinners = cx.update(|_, cx| crate::icons::visible_spinners(cx));
        assert_eq!(spinners, 3, "the sidebar shows {spinners} spinners");
        let (sidebar, rows, panes) = (renders(), rows_built(), super::super::tests::panes());

        // Drive the same notification as SpinClock. The icon tests exercise
        // its timer, while this test checks which views each repaint touches.
        for _ in 0..5 {
            let before = crate::icons::tests::layer_paints();
            layer.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert!(crate::icons::tests::layer_paints() > before);
        }
        assert_eq!(renders(), sidebar, "a tick rendered the sidebar");
        assert_eq!(rows_built(), rows, "a tick built the sidebar's rows");
        assert_eq!(
            super::super::tests::panes(),
            panes,
            "a tick rendered the pane"
        );
    }

    #[gpui::test]
    fn a_hidden_sidebar_leaves_no_spinners_turning(cx: &mut TestAppContext) {
        let (_, cx, _) = mount_listing(cx, rows(4, 3));
        let spinners =
            |cx: &mut VisualTestContext| cx.update(|_, cx| crate::icons::visible_spinners(cx));
        assert_eq!(spinners(cx), 3);

        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::ToggleSidebar));
        cx.run_until_parked();
        assert_eq!(
            spinners(cx),
            0,
            "the layer turns the hidden sidebar's spinners"
        );
        let painted = crate::icons::tests::layer_paints();
        for _ in 0..5 {
            cx.executor().advance_clock(Duration::from_millis(34));
            cx.run_until_parked();
        }
        assert_eq!(
            crate::icons::tests::layer_paints(),
            painted,
            "the hidden sidebar's spinners kept turning"
        );

        // Shown again, its spinners turn again.
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::ToggleSidebar));
        cx.run_until_parked();
        assert_eq!(spinners(cx), 3);
    }

    #[gpui::test]
    fn a_working_snoozed_agent_spins_only_while_its_group_is_open(cx: &mut TestAppContext) {
        use chasm_protocol::{Disposition, Row, SnoozeUntil};
        let mut listed = rows(1, 1);
        for row in &mut listed {
            if let Row::Session(s) = row {
                s.disposition = Some(Disposition::Snoozed {
                    until: SnoozeUntil::UntilWoken {},
                    since_ms: 1,
                });
            }
        }
        let (shell, cx, _) = mount_listing(cx, listed);
        let mut spinners = |open: bool| {
            shell.update(cx, |shell, cx| {
                if shell.folds.snoozed_open != open {
                    shell.folds.toggle_snoozed();
                }
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|_, cx| crate::icons::visible_spinners(cx))
        };
        // One of the two works.
        assert_eq!(spinners(true), 1);
        assert_eq!(spinners(false), 0);
        assert_eq!(spinners(true), 1);
    }

    #[gpui::test]
    fn a_frame_draws_the_pane_again_for_what_changed_unnotified(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let panes = super::super::tests::panes();

        // A frame for the sidebar alone replays the pane.
        let sidebar = cx.update(|_, cx| shell.read(cx).sidebar.as_ref().unwrap().0.clone());
        sidebar.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            super::super::tests::panes(),
            panes,
            "the pane drew for the sidebar"
        );

        // The pane's notice changed without the shell being notified.
        shell.update(cx, |shell, _| {
            shell.notice = Some(super::super::Notice::Failed("a notice".into()))
        });
        sidebar.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(
            super::super::tests::panes() > panes,
            "the pane kept showing a stale notice"
        );
    }

    #[gpui::test]
    fn a_change_the_window_doesnt_show_draws_no_frame(cx: &mut TestAppContext) {
        let (_, cx) = mount(cx);
        let frames = super::super::tests::frames();
        assert!(frames > 0, "the window never drew");

        // A draft saved in the background changes nothing on screen.
        let session = "00000000000000000000000001".parse().unwrap();
        cx.update(|_, cx| {
            Actions::global(cx).update(cx, |a, cx| {
                let empty = chasm_protocol::Draft {
                    attachments: Vec::new(),
                    rev: chasm_protocol::DraftRev(1),
                    text: String::new(),
                };
                a.live_draft(session, &empty, cx);
                a.edited(session, "typed", cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(
            super::super::tests::frames(),
            frames,
            "a draft the window doesn't show drew a frame"
        );
    }

    #[gpui::test]
    fn inline_project_rename_commits_cancels_resets_and_unhides_sidebar(cx: &mut TestAppContext) {
        use chasm_protocol::{Action, ProjectKind, Topic};

        let (shell, cx) = mount(cx);
        cx.update(|window, cx| {
            window.activate_window();
            crate::tabs::init(cx);
        });
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = super::super::tests::workspace_events(cx, 0, Vec::new());
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows(2, 1)), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        let project = ProjectId("p".into());
        let rename = |a: &Action| matches!(a, Action::RenameProject { .. });
        let renaming = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, _| shell.renaming.as_ref()?.project().cloned())
        };

        // Select the worktree so Cmd::RenameProject targets `project`.
        let worktree = WorktreeRef {
            project: project.clone(),
            path: "/w/0".into(),
        };
        shell.update(cx, |shell, cx| {
            shell.worktree = Some(worktree.clone());
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            shell.read_with(cx, |shell, cx| shell
                .blocked(crate::prefix::Cmd::RenameProject, cx)),
            None
        );

        // Hide the sidebar, then invoke Cmd::RenameProject: it unhides the sidebar
        // and opens the focused inline editor.
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::ToggleSidebar));
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.sidebar_hidden));

        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::RenameProject));
        cx.run_until_parked();
        assert!(!shell.read_with(cx, |shell, _| shell.sidebar_hidden));
        assert_eq!(renaming(cx), Some(project.clone()));

        // Escape cancels without sending an action.
        cx.simulate_input("discarded");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(renaming(cx), None);
        assert!(super::super::tests::last_acted(cx, rename).is_none());

        // Leaving text unchanged sends no action.
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::RenameProject));
        cx.run_until_parked();
        assert_eq!(renaming(cx), Some(project.clone()));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(renaming(cx), None);
        assert!(super::super::tests::last_acted(cx, rename).is_none());

        // Typing a new name and pressing Enter sends Action::RenameProject.
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::RenameProject));
        cx.run_until_parked();
        assert_eq!(renaming(cx), Some(project.clone()));
        cx.simulate_input("app");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(renaming(cx), None);
        assert_eq!(
            super::super::tests::last_acted(cx, rename).map(|(_, a)| a),
            Some(Action::RenameProject {
                project: project.clone(),
                name: "app".into(),
            })
        );

        // Clearing the input and pressing Enter sends empty name to reset.
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::RenameProject));
        cx.run_until_parked();
        assert_eq!(renaming(cx), Some(project.clone()));
        cx.simulate_keystrokes("backspace enter");
        cx.run_until_parked();
        assert_eq!(renaming(cx), None);
        assert_eq!(
            super::super::tests::last_acted(cx, rename).map(|(_, a)| a),
            Some(Action::RenameProject {
                project: project.clone(),
                name: String::new(),
            })
        );

        // Blur commits the edited name exactly once.
        let before_blur = super::super::tests::acted(cx)
            .into_iter()
            .filter(|(_, a)| rename(a))
            .count();
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::RenameProject));
        cx.run_until_parked();
        assert_eq!(renaming(cx), Some(project.clone()));
        cx.simulate_input("blurred-name");
        let focus = shell.read_with(cx, |shell, _| shell.focus.clone());
        cx.update(|window, cx| {
            window.focus(&focus, cx);
            window.refresh();
        });
        cx.run_until_parked();
        assert_eq!(renaming(cx), None);
        let rename_actions: Vec<_> = super::super::tests::acted(cx)
            .into_iter()
            .filter(|(_, a)| rename(a))
            .collect();
        assert_eq!(rename_actions.len(), before_blur + 1);
        assert_eq!(
            rename_actions.last().map(|(_, a)| a.clone()),
            Some(Action::RenameProject {
                project: project.clone(),
                name: "blurred-name".into(),
            })
        );

        // Focus mode inline rename works on the focused heading.
        shell.update(cx, |shell, cx| {
            shell.folds.focused = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::RenameProject));
        cx.run_until_parked();
        assert_eq!(renaming(cx), Some(project.clone()));
        cx.simulate_input("focused-app");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(renaming(cx), None);
        assert_eq!(
            super::super::tests::last_acted(cx, rename).map(|(_, a)| a),
            Some(Action::RenameProject {
                project: project.clone(),
                name: "focused-app".into(),
            })
        );

        // Home is blocked from Cmd::RenameProject.
        shell.update(cx, |shell, _| {
            let mut model = (*shell.model).clone();
            if let Some(p) = model.projects.iter_mut().find(|p| p.id == project) {
                p.kind = ProjectKind::Home;
            }
            shell.model = Rc::new(model);
        });
        let blocked = shell.read_with(cx, |shell, cx| {
            shell.blocked(crate::prefix::Cmd::RenameProject, cx)
        });
        assert!(
            blocked.as_deref().is_some_and(|s| s.contains("Home")),
            "{blocked:?}"
        );
    }

    #[gpui::test]
    fn offscreen_project_rename_scrolls_into_view_and_cancels_when_hidden(cx: &mut TestAppContext) {
        use chasm_protocol::{Action, ProjectRow, Row, SessionStatus, Topic, WorktreeRow};

        let (shell, cx) = mount(cx);
        cx.update(|window, cx| {
            window.activate_window();
            crate::tabs::init(cx);
        });
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = super::super::tests::workspace_events(cx, 0, Vec::new());

        // Build 25 projects so the last one starts well below the viewport.
        let mut all_rows = Vec::new();
        for i in 0..25u8 {
            let pid = ProjectId(format!("p{i:02}"));
            let path = format!("/w/p{i:02}");
            all_rows.push(Row::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: pid.clone(),
                name: format!("proj-{i:02}"),
                renamed: None,
                root: path.clone(),
                common_git_dir: Some(format!("{path}/.git")),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }));
            all_rows.push(Row::Worktree(WorktreeRow {
                project: pid.clone(),
                path: path.clone(),
                branch: Some("main".into()),
                head: None,
                main: true,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
                upstream: None,
            }));
            all_rows.push(Row::Session(chasm_protocol::SessionSummary {
                id: format!("000000000000000000000000{:02}", i + 1)
                    .parse()
                    .unwrap(),
                cwd: path.clone(),
                project: Some(pid.clone()),
                worktree: Some(WorktreeRef { project: pid, path }),
                title: Some(format!("agent-{i:02}")),
                status: SessionStatus::Idle {},
                profile: String::new(),
                parent: None,
                side_chat_of: None,
                harness: chasm_model::Harness::Claude,
                approvals: Default::default(),
                model: None,
                mode: None,
                effort: None,
                defaults: None,
                run_approvals: None,
                clock: None,
                effective_attention: None,
                usage_limit: None,
                unseen: false,
                completed: false,
                last_turn_failed: false,
                disposition: None,
                stop: None,
                draft_preview: None,
                queued: 0,
                armed: None,
                unprompted: false,
                background: None,
                subagents: Vec::new(),
                open_request: None,
                open_request_ids: Vec::new(),
                created_ms: i as i64,
                last_activity_ms: i as i64,
            }));
        }
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, all_rows), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();

        let last_id = ProjectId("p24".into());
        let last_wt = WorktreeRef {
            project: last_id.clone(),
            path: "/w/p24".into(),
        };
        shell.update(cx, |shell, cx| {
            shell.worktree = Some(last_wt.clone());
            cx.notify();
        });
        cx.run_until_parked();

        // Invoke rename on the offscreen last project: it scrolls into view,
        // mounts, and takes focus so typing + Enter commits.
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::RenameProject));
        cx.run_until_parked();
        assert_eq!(
            shell.read_with(cx, |shell, _| shell.renaming.as_ref()?.project().cloned()),
            Some(last_id.clone())
        );
        cx.simulate_input("bottom-renamed");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            super::super::tests::last_acted(cx, |a| matches!(a, Action::RenameProject { .. }))
                .map(|(_, a)| a),
            Some(Action::RenameProject {
                project: last_id.clone(),
                name: "bottom-renamed".into(),
            })
        );

        // Hiding the sidebar while a project rename is pending cancels it so
        // reopening the sidebar later does not steal focus.
        shell.update_in(cx, |shell, window, cx| {
            shell.start_project_rename(last_id.clone(), window, cx);
            shell.set_sidebar_hidden(true, window, cx);
        });
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.pending_rename.is_none()));
        assert!(shell.read_with(cx, |shell, _| shell.renaming.is_none()));
        cx.dispatch_action(crate::prefix::Run(crate::prefix::Cmd::ToggleSidebar));
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.renaming.is_none()));
    }
}
