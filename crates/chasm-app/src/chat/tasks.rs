//! The task dock above the composer (`.tdock`): the session's latest task
//! list while its work goes on, led by a progress ring. Opened, it lists
//! every task, the done ones of a long list folded. It animates what
//! changed since it last drew, in the chat whose session it is.

use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::time::{Duration, Instant};

use chasm_model::{ItemBody, ItemStatus, LiveState, ScopeId, Todo, TodoStatus, TurnState};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, Context, Div, ElementId, PathBuilder, Pixels,
    Rgba, ScrollHandle, SharedString, Transformation, Window, canvas, div, point, prelude::*, px,
    radians, size,
};

use super::ChatView;
use super::ui;
use crate::icons::{Icon, icon};
use crate::style;
use crate::tabs::tip;

/// A list longer than this folds the done tasks before the current one.
const FOLD_OVER: usize = 8;
/// An open list scrolls past this height.
const LIST_MAX: Pixels = px(268.);

/// The dock's state in one chat.
#[derive(Default)]
pub(super) struct TaskDock {
    open: bool,
    /// The folded done tasks show, until the list closes.
    all: bool,
    /// The list as last drawn.
    seen: Option<Seen>,
    /// What changed when it was last drawn differently, for its motion.
    change: Change,
    /// When the chevron last turned.
    turned: Option<Instant>,
    scroll: ScrollHandle,
    /// The current task scrolls into view once the list has drawn.
    focus: bool,
}

struct Seen {
    done: usize,
    current: Option<String>,
    finished: Vec<String>,
}

#[derive(Default)]
struct Change {
    /// Names the animations of this change, so the next restarts them.
    epoch: u64,
    at: Option<Instant>,
    /// The ring's done count before.
    ring_from: Option<usize>,
    /// The current task changed.
    title: bool,
    /// Tasks done since.
    fresh: Vec<String>,
}

impl Change {
    /// Its `motion` is still under way.
    fn moving(&self, motion: Duration) -> bool {
        self.at.is_some_and(|at| at.elapsed() < motion)
    }

    /// Names the animation `name` of item `k` in this change.
    fn id(&self, name: &str, k: usize) -> ElementId {
        ElementId::NamedInteger(format!("{name}-{}", self.epoch).into(), k as u64)
    }
}

/// What the session is doing, which tints the ring and the current task.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Running,
    Waiting,
    Idle,
}

impl Activity {
    fn color(self) -> Rgba {
        match self {
            Activity::Running => style::run(),
            Activity::Waiting => style::wait(),
            Activity::Idle => style::muted(),
        }
    }
}

/// The latest whole task list, while the turn runs or a task is left.
struct TaskList {
    todos: Vec<Todo>,
    done: usize,
    current: Option<usize>,
    activity: Activity,
}

impl TaskList {
    /// The done tasks folded into one line: on a long list, those before
    /// the last one before the current task.
    fn folded(&self, all: bool) -> usize {
        let at = self.current.unwrap_or(self.done);
        if all || self.todos.len() <= FOLD_OVER || at < 3 {
            0
        } else {
            at - 1
        }
    }

    /// The current task's row in the open list.
    fn current_row(&self, all: bool) -> Option<usize> {
        let folded = self.folded(all);
        self.current.map(|k| k - folded + usize::from(folded > 0))
    }
}

impl ChatView {
    fn task_list(&self, state: &LiveState, cx: &App) -> Option<TaskList> {
        let hub = self.hub.read(cx);
        let view = self.view(hub, &ScopeId::Main {})?;
        let todos = view
            .rows
            .values()
            .rev()
            .filter(|r| r.item.status == ItemStatus::Complete)
            .find_map(|r| match &r.item.body {
                ItemBody::TodoList { todos } => Some(todos),
                _ => None,
            })?;
        let running = matches!(state.turn, TurnState::Running { .. });
        let done = todos
            .iter()
            .filter(|t| t.status == TodoStatus::Completed)
            .count();
        if todos.is_empty() || (!running && done == todos.len()) {
            return None;
        }
        Some(TaskList {
            current: todos
                .iter()
                .position(|t| t.status == TodoStatus::InProgress),
            todos: todos.clone(),
            done,
            activity: match () {
                _ if !state.open_requests.is_empty() => Activity::Waiting,
                _ if running => Activity::Running,
                _ => Activity::Idle,
            },
        })
    }

    /// Notes what changed in the list since it was last drawn, and once
    /// the list has drawn, scrolls a new current task into view.
    pub(super) fn track_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = self
            .live_ref(cx)
            .and_then(|live| self.task_list(&live.state, cx));
        let dock = &mut self.tasks;
        let Some(list) = list else {
            dock.seen = None;
            return;
        };
        let current = list.current.map(|k| list.todos[k].content.clone());
        let finished: Vec<String> = list
            .todos
            .iter()
            .filter(|t| t.status == TodoStatus::Completed)
            .map(|t| t.content.clone())
            .collect();
        if let Some(seen) = &dock.seen {
            let title = seen.current != current;
            let ring_from = (seen.done < list.done).then_some(seen.done);
            let fresh: Vec<String> = finished
                .iter()
                .filter(|t| !seen.finished.contains(t))
                .cloned()
                .collect();
            if title || ring_from.is_some() || !fresh.is_empty() {
                dock.change = Change {
                    epoch: dock.change.epoch + 1,
                    at: (!cx.reduce_motion()).then(Instant::now),
                    ring_from,
                    title,
                    fresh,
                };
            }
            dock.focus |= title;
        }
        dock.seen = Some(Seen {
            done: list.done,
            current,
            finished,
        });
        if dock.open
            && std::mem::take(&mut dock.focus)
            && let Some(row) = list.current_row(dock.all)
        {
            cx.on_next_frame(window, move |this, _, cx| this.scroll_tasks_to(row, cx));
        }
    }

    /// Scrolls the open list so `row` sits a third of the way down.
    fn scroll_tasks_to(&mut self, row: usize, cx: &mut Context<Self>) {
        let scroll = &self.tasks.scroll;
        let Some(item) = scroll.bounds_for_item(row) else {
            return;
        };
        let view = scroll.bounds();
        let offset = scroll.offset();
        let top = item.top() - view.top() - offset.y;
        let y = (top - view.size.height / 3.)
            .min(scroll.max_offset().y)
            .max(px(0.));
        scroll.set_offset(point(offset.x, -y));
        cx.notify();
    }

    /// The dock: one line, and open, the list under it. An `inert` dock,
    /// in another chat's preview, stays shut, still and takes no click.
    pub(super) fn task_strip(
        &self,
        state: &LiveState,
        inert: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.task_list(state, cx)?;
        let dock = &self.tasks;
        let change = if inert {
            &Change::default()
        } else {
            &dock.change
        };
        let n = list.todos.len();
        let open = dock.open && !inert;
        let glyph = if list.done == n {
            icon(Icon::CheckCircle, style::icon::I14)
                .text_color(style::run())
                .into_any_element()
        } else {
            let color = list.activity.color();
            match change.ring_from {
                Some(from) if change.moving(style::motion::RING) => {
                    let (from, to) = (from as f32 / n as f32, list.done as f32 / n as f32);
                    ring_slot(14.)
                        .with_animation(
                            change.id("task-ring", 0),
                            Animation::new(style::motion::RING).with_easing(gpui::ease_in_out),
                            move |el, t| el.child(ring(14., from + (to - from) * t, color)),
                        )
                        .into_any_element()
                }
                _ => ring_slot(14.)
                    .child(ring(14., list.done as f32 / n as f32, color))
                    .into_any_element(),
            }
        };
        let text = if open {
            head_text("Tasks", style::text()).into_any_element()
        } else {
            let (line, color) = match list.current {
                Some(k) => (list.todos[k].content.clone(), style::text()),
                None if list.done == n => ("All tasks done".to_owned(), style::text()),
                None => (
                    list.todos
                        .iter()
                        .find(|t| t.status == TodoStatus::Pending)
                        .map(|t| t.content.clone())
                        .unwrap_or_default(),
                    style::muted(),
                ),
            };
            let text = head_text(line, color);
            if change.title && change.moving(style::motion::TASK_TITLE) {
                text.with_animation(
                    change.id("task-title", 0),
                    Animation::new(style::motion::TASK_TITLE).with_easing(ease_out),
                    |el, t| el.relative().top(px(4. * (1. - t))).opacity(t),
                )
                .into_any_element()
            } else {
                text.into_any_element()
            }
        };
        let turned = dock.turned.filter(|_| !inert);
        let chevron = div().flex_none().flex().with_animation(
            ElementId::NamedInteger("task-chevron".into(), u64::from(open)),
            Animation::new(style::motion::CHEVRON).with_easing(ease_out),
            move |el, t| {
                let t = if turned.is_some_and(|at| at.elapsed() < style::motion::CHEVRON) {
                    t
                } else {
                    1.
                };
                let angle = if open { t } else { 1. - t } * FRAC_PI_2;
                el.child(
                    icon(Icon::ChevronRight, style::icon::I11)
                        .text_color(style::faint())
                        .group_hover("task-head", |s| s.text_color(style::muted()))
                        .with_transformation(Transformation::rotate(radians(angle))),
                )
            },
        );
        let header = div()
            .id("tasks")
            .group("task-head")
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(px(30.))
            .pl(style::space::S10)
            .pr(style::space::S8)
            .text_color(style::muted())
            .when(!inert, |d| {
                d.cursor_pointer()
                    .tooltip(move |_, cx| {
                        tip(
                            if open {
                                "Hide the task list"
                            } else {
                                "Show the task list"
                            },
                            cx,
                        )
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        let dock = &mut this.tasks;
                        dock.open = !dock.open;
                        dock.all &= dock.open;
                        dock.focus = dock.open;
                        dock.turned = (!cx.reduce_motion()).then(Instant::now);
                        cx.notify();
                    }))
            })
            .child(glyph)
            .child(text)
            .child(
                div()
                    .flex_none()
                    .font_family(style::mono())
                    .text_size(style::size::S11)
                    .text_color(style::faint())
                    .child(format!("{}/{n}", list.done)),
            )
            .child(chevron);
        let rows = open.then(|| self.task_rows(&list, cx));
        Some(
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .overflow_hidden()
                .text_size(style::size::S12_5)
                .child(header)
                .children(rows)
                .into_any_element(),
        )
    }

    /// The open list: a row per task, after a line for the folded ones.
    fn task_rows(&self, list: &TaskList, cx: &Context<Self>) -> impl IntoElement {
        let change = &self.tasks.change;
        let folded = list.folded(self.tasks.all);
        let fold = (folded > 0).then(|| {
            task_row(
                "task-fold".into(),
                icon(Icon::Check, style::icon::I12)
                    .text_color(style::faint())
                    .into_any_element(),
                format!("{folded} done"),
                style::faint(),
            )
            .cursor_pointer()
            .hover(|s| s.text_color(style::text2()))
            .tooltip(|_, cx| tip("Show the done tasks", cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.tasks.all = true;
                cx.notify();
            }))
        });
        let rows = list.todos.iter().enumerate().skip(folded).map(|(k, t)| {
            let id = ElementId::NamedInteger("task".into(), k as u64);
            let title = t.content.clone();
            match t.status {
                TodoStatus::Completed => {
                    let fresh = change.fresh.contains(&t.content);
                    let check = icon(Icon::Check, style::icon::I12).text_color(style::muted());
                    let glyph = if fresh && change.moving(style::motion::TASK_CHECK) {
                        div()
                            .flex()
                            .with_animation(
                                change.id("task-check", k),
                                Animation::new(style::motion::TASK_CHECK).with_easing(ease_out),
                                move |el, t| {
                                    let s = 0.4 + 0.6 * t;
                                    el.opacity(t).child(
                                        icon(Icon::Check, style::icon::I12)
                                            .text_color(style::muted())
                                            .with_transformation(Transformation::scale(size(s, s))),
                                    )
                                },
                            )
                            .into_any_element()
                    } else {
                        check.into_any_element()
                    };
                    let row = task_row(id, glyph, t.content.clone(), style::faint())
                        .tooltip(move |_, cx| tip(title.clone(), cx));
                    if fresh && change.moving(style::motion::TASK_FADE) {
                        row.with_animation(
                            change.id("task-fade", k),
                            Animation::new(style::motion::TASK_FADE).with_easing(ease_out),
                            |el, t| el.text_color(style::mix(style::faint(), t, style::text2())),
                        )
                        .into_any_element()
                    } else {
                        row.into_any_element()
                    }
                }
                TodoStatus::InProgress => {
                    let glyph = match list.activity {
                        Activity::Running => ui::spinner(10., style::run()),
                        activity => icon(Icon::Dot, style::icon::I12)
                            .text_color(activity.color())
                            .into_any_element(),
                    };
                    task_row(id, glyph, t.content.clone(), style::strong())
                        .bg(style::panel2())
                        .into_any_element()
                }
                TodoStatus::Pending => task_row(
                    id,
                    icon(Icon::Circle, style::icon::I12)
                        .text_color(style::faint())
                        .into_any_element(),
                    t.content.clone(),
                    style::text2(),
                )
                .tooltip(move |_, cx| tip(title.clone(), cx))
                .into_any_element(),
            }
        });
        div()
            .id("task-list")
            .track_scroll(&self.tasks.scroll)
            .max_h(LIST_MAX)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(style::border())
            .pt(px(3.))
            .pb(style::space::S4)
            .children(fold.map(IntoElement::into_any_element))
            .children(rows)
    }
}

/// A row of the open list (`.ti`): the glyph in a 14px slot, so its text
/// lines up with the header's, then the text, cut short unless current.
fn task_row(id: ElementId, glyph: AnyElement, text: String, color: Rgba) -> gpui::Stateful<Div> {
    let wraps = color == style::strong();
    div()
        .id(id)
        .flex()
        .items_start()
        .gap(style::space::S8)
        .px(style::space::S10)
        .py(style::space::S4)
        .line_height(px(16.))
        .text_color(color)
        .child(
            div()
                .flex_none()
                .w(px(14.))
                .h(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .child(glyph),
        )
        .child(
            div()
                .min_w_0()
                .when(!wraps, |d| {
                    d.overflow_hidden().text_ellipsis().whitespace_nowrap()
                })
                .child(SharedString::from(text)),
        )
}

/// The header's text, cut short to one line.
fn head_text(text: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .text_color(color)
        .group_hover("task-head", |s| s.text_color(style::strong()))
        .child(text.into())
}

fn ring_slot(size: f32) -> Div {
    div().flex_none().size(px(size))
}

/// A progress ring (`.tring`), `size` px square: a track all round and,
/// clockwise from twelve o'clock, an arc of `share` of it in `color`.
pub(super) fn ring(size: f32, share: f32, color: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_ring(bounds, share, color, window),
    )
    .flex_none()
    .size(px(size))
}

fn paint_ring(bounds: Bounds<Pixels>, share: f32, color: Rgba, window: &mut Window) {
    // Drawn on the prototype's 14px grid.
    let unit = bounds.size.width / 14.;
    let center = bounds.center();
    let r = unit * 5.5;
    let at = |angle: f32| point(center.x + r * angle.sin(), center.y - r * angle.cos());
    let arc = |share: f32| {
        let mut path = PathBuilder::stroke(unit * 1.6);
        path.move_to(at(0.));
        // An arc can't end where it starts: a whole turn is two halves.
        let angle = TAU * share.clamp(0., 1.);
        if angle > PI {
            path.arc_to(point(r, r), px(0.), false, true, at(PI));
        }
        path.arc_to(point(r, r), px(0.), false, true, at(angle));
        path.build().ok()
    };
    if let Some(track) = arc(1.) {
        window.paint_path(track, style::edge());
    }
    if share > 0.
        && let Some(done) = arc(share)
    {
        window.paint_path(done, color);
    }
}

/// CSS's `ease-out`, near enough.
fn ease_out(t: f32) -> f32 {
    1. - (1. - t) * (1. - t)
}
