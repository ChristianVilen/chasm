//! The task dock above the composer (`.tdock`), after t3code's task
//! section: a "Tasks" heading with the count and a chevron, then the
//! current step, or every step when open, from the live snapshot's task
//! list. Steps show how long they took, as chasmd timed them.

use std::f32::consts::FRAC_PI_2;
use std::time::{Duration, Instant};

use chasm_model::{LiveState, LiveTodo, TodoStatus, TurnState};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, ElementId, FontWeight, SharedString,
    Transformation, div, prelude::*, radians,
};

use super::ChatView;
use super::dock::duration;
use crate::icons::{Icon, icon};
use crate::style;
use crate::tabs::tip;

/// An open list scrolls past this height.
const LIST_MAX: gpui::Rems = style::r(192.);

/// The dock's state in one chat.
#[derive(Default)]
pub(super) struct TaskDock {
    open: bool,
    /// When the chevron last turned.
    turned: Option<Instant>,
}

/// The agent's task list, while the turn runs or a step is left.
struct TaskList<'a> {
    todos: &'a [LiveTodo],
    done: usize,
}

/// The list the dock shows, if any.
fn task_list(state: &LiveState) -> Option<TaskList<'_>> {
    let todos = state.todos.as_slice();
    let running = matches!(state.turn, TurnState::Running { .. });
    let done = todos
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    if todos.is_empty() || (!running && done == todos.len()) {
        return None;
    }
    Some(TaskList { todos, done })
}

impl ChatView {
    /// The dock: the heading over the current step, or open, every step.
    /// An `inert` dock, in another chat's preview, stays shut and takes
    /// no click.
    pub(super) fn task_strip(
        &self,
        state: &LiveState,
        inert: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let list = task_list(state)?;
        let n = list.todos.len();
        let done = list.done;
        let open = self.tasks.open && !inert;
        let turned = self.tasks.turned.filter(|_| !inert);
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
                    icon(Icon::ChevronRight, style::icon::I12)
                        .text_color(style::faint())
                        .when(!inert, |i| {
                            i.group_hover("task-head", |s| s.text_color(style::muted()))
                        })
                        .with_transformation(Transformation::rotate(radians(angle))),
                )
            },
        );
        let count = div()
            .text_size(style::size::S11)
            .font_weight(FontWeight::MEDIUM)
            .font_features(style::tabular())
            .text_color(if done == n {
                style::run()
            } else {
                style::muted()
            })
            .child(format!("{done}/{n}"));
        let header = div()
            .id("tasks")
            .group("task-head")
            .flex()
            .items_center()
            .gap(style::space::S8)
            .min_h(style::r(30.))
            .pl(style::space::S12)
            .pr(style::space::S6)
            .when(!inert, |d| {
                let verb = if open { "Collapse" } else { "Expand" };
                let label = SharedString::from(format!("{verb} tasks, {done} of {n} completed"));
                d.cursor_pointer()
                    .tooltip(move |_, cx| tip(label.clone(), cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let dock = &mut this.tasks;
                        dock.open = !dock.open;
                        dock.turned = (!cx.reduce_motion()).then(Instant::now);
                        cx.notify();
                    }))
            })
            .child(
                div()
                    .flex_1()
                    .text_size(style::size::S11)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::muted())
                    .child("Tasks"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S4)
                    .px(style::r(5.))
                    .py(style::space::S2)
                    .rounded(style::radius::R5)
                    .when(!inert, |d| {
                        d.group_hover("task-head", |s| s.bg(style::hover()))
                    })
                    .child(count)
                    .child(chevron),
            );
        let rows: Vec<AnyElement> = if open {
            list.todos
                .iter()
                .enumerate()
                .map(|(k, t)| step(k, t))
                .collect()
        } else {
            // The running step, else the next one.
            let current = (list.todos.iter().enumerate())
                .find(|(_, t)| t.status == TodoStatus::InProgress)
                .or_else(|| {
                    (list.todos.iter().enumerate()).find(|(_, t)| t.status == TodoStatus::Pending)
                });
            vec![match current {
                Some((k, t)) => step(k, t),
                None => row()
                    .text_color(style::alpha(style::muted(), 0.6))
                    .child("All done")
                    .into_any_element(),
            }]
        };
        Some(
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .overflow_hidden()
                .child(header)
                .child(
                    div()
                        .id("task-list")
                        .max_h(LIST_MAX)
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .pb(style::space::S6)
                        .text_size(style::size::S12)
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}

/// A step's row (`.ti`): its glyph, its title, wrapped, and its time.
fn step(k: usize, todo: &LiveTodo) -> AnyElement {
    let (glyph, glyph_color, color) = match todo.status {
        TodoStatus::Completed => (Icon::Check, style::run(), style::alpha(style::muted(), 0.6)),
        TodoStatus::InProgress => (
            Icon::StepRunning,
            style::accent(),
            style::alpha(style::text(), 0.9),
        ),
        TodoStatus::Pending => (
            Icon::StepPending,
            style::alpha(style::muted(), 0.4),
            style::muted(),
        ),
    };
    let time = || {
        div()
            .flex_none()
            .text_size(style::size::S10_5)
            .font_features(style::tabular())
    };
    let worked = todo.worked_ms(now_ms());
    let time = match (todo.status, worked) {
        (TodoStatus::Completed, Some(ms)) if todo.ended_ms.is_some() => Some(
            time()
                .child(duration(ms / 1000))
                .text_color(style::alpha(style::muted(), 0.5))
                .into_any_element(),
        ),
        // Stands while no turn runs.
        (TodoStatus::InProgress, Some(ms)) if todo.idle_since.is_some() => Some(
            time()
                .text_color(style::muted())
                .child(duration(ms / 1000))
                .into_any_element(),
        ),
        // Counts up once a second, waiting on approval too.
        (TodoStatus::InProgress, Some(_)) => {
            let todo = todo.clone();
            Some(
                time()
                    .text_color(style::muted())
                    .with_animation(
                        ElementId::NamedInteger("task-since".into(), k as u64),
                        Animation::new(Duration::from_secs(1))
                            .repeat()
                            .with_max_fps(1.),
                        move |el, _| {
                            el.child(duration(todo.worked_ms(now_ms()).unwrap_or(0) / 1000))
                        },
                    )
                    .into_any_element(),
            )
        }
        _ => None,
    };
    row()
        .child(
            div()
                .flex_none()
                .h(style::r(16.))
                .flex()
                .items_center()
                .child(icon(glyph, style::icon::I14).text_color(glyph_color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(color)
                .child(SharedString::from(todo.content.clone())),
        )
        .children(time)
        .into_any_element()
}

fn row() -> Div {
    div()
        .flex()
        .items_start()
        .gap(style::space::S8)
        .px(style::space::S12)
        .py(style::space::S4)
        .line_height(style::r(16.))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// CSS's `ease-out`, near enough.
fn ease_out(t: f32) -> f32 {
    1. - (1. - t) * (1. - t)
}
