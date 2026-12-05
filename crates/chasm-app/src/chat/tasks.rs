//! The task dock above the composer (`.tdock`), after t3code's task
//! section: a "Tasks" heading with the count and a chevron, then the
//! current step, or every step when open. Steps show how long they took,
//! timed from the transcript's task updates.

use std::collections::HashMap;
use std::f32::consts::FRAC_PI_2;
use std::time::{Duration, Instant};

use chasm_model::{ItemBody, ItemStatus, LiveState, ScopeId, Todo, TodoStatus, TurnState};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, Div, ElementId, FontWeight, Pixels,
    SharedString, Transformation, div, prelude::*, px, radians,
};

use super::ChatView;
use super::dock::duration;
use crate::icons::{Icon, icon};
use crate::style;
use crate::tabs::tip;

/// An open list scrolls past this height.
const LIST_MAX: Pixels = px(192.);

/// The dock's state in one chat.
#[derive(Default)]
pub(super) struct TaskDock {
    open: bool,
    /// When the chevron last turned.
    turned: Option<Instant>,
}

/// The latest whole task list, while the turn runs or a step is left.
struct TaskList {
    todos: Vec<Todo>,
    done: usize,
    spans: HashMap<String, Span>,
}

/// When a step started and, once done, ended, in Unix milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: i64,
    end: Option<i64>,
}

/// Times each step by the task updates, `(at_ms, todos)` in order: from
/// the first that shows it running to the first after that shows it
/// done. A step never seen running has no time; one running again
/// restarts, and one put back to pending loses its time.
fn spans<'a>(updates: impl IntoIterator<Item = (i64, &'a [Todo])>) -> HashMap<String, Span> {
    let mut spans: HashMap<String, Span> = HashMap::new();
    for (at, todos) in updates {
        for t in todos {
            match t.status {
                TodoStatus::InProgress => {
                    if spans.get(&t.content).is_none_or(|s| s.end.is_some()) {
                        let span = Span {
                            start: at,
                            end: None,
                        };
                        spans.insert(t.content.clone(), span);
                    }
                }
                TodoStatus::Completed => {
                    if let Some(span) = spans.get_mut(&t.content)
                        && span.end.is_none()
                    {
                        span.end = Some(at);
                    }
                }
                TodoStatus::Pending => {
                    spans.remove(&t.content);
                }
            }
        }
    }
    spans
}

impl ChatView {
    fn task_list(&self, state: &LiveState, cx: &App) -> Option<TaskList> {
        let hub = self.hub.read(cx);
        let view = self.view(hub, &ScopeId::Main {})?;
        let updates: Vec<(i64, &[Todo])> = view
            .rows
            .values()
            .filter(|r| r.item.status == ItemStatus::Complete)
            .filter_map(|r| match &r.item.body {
                ItemBody::TodoList { todos } => Some((r.item.at_ms, todos.as_slice())),
                _ => None,
            })
            .collect();
        let todos = updates.last()?.1;
        let running = matches!(state.turn, TurnState::Running { .. });
        let done = todos
            .iter()
            .filter(|t| t.status == TodoStatus::Completed)
            .count();
        if todos.is_empty() || (!running && done == todos.len()) {
            return None;
        }
        Some(TaskList {
            todos: todos.to_vec(),
            done,
            spans: spans(updates),
        })
    }

    /// The dock: the heading over the current step, or open, every step.
    /// An `inert` dock, in another chat's preview, stays shut and takes
    /// no click.
    pub(super) fn task_strip(
        &self,
        state: &LiveState,
        inert: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.task_list(state, cx)?;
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
            .min_h(px(30.))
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
                    .px(px(5.))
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
                .map(|(k, t)| step(k, t, &list.spans))
                .collect()
        } else {
            // The running step, else the next one.
            let current = (list.todos.iter().enumerate())
                .find(|(_, t)| t.status == TodoStatus::InProgress)
                .or_else(|| {
                    (list.todos.iter().enumerate()).find(|(_, t)| t.status == TodoStatus::Pending)
                });
            vec![match current {
                Some((k, t)) => step(k, t, &list.spans),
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
fn step(k: usize, todo: &Todo, spans: &HashMap<String, Span>) -> AnyElement {
    let span = spans.get(&todo.content);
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
    let time = match (todo.status, span) {
        (
            TodoStatus::Completed,
            Some(&Span {
                start,
                end: Some(end),
            }),
        ) => Some(
            time()
                .child(duration((end - start) / 1000))
                .text_color(style::alpha(style::muted(), 0.5))
                .into_any_element(),
        ),
        // Counts up once a second, waiting on approval too.
        (TodoStatus::InProgress, Some(&Span { start, .. })) => Some(
            time()
                .text_color(style::muted())
                .with_animation(
                    ElementId::NamedInteger("task-since".into(), k as u64),
                    Animation::new(Duration::from_secs(1))
                        .repeat()
                        .with_max_fps(1.),
                    move |el, _| el.child(duration((now_ms() - start) / 1000)),
                )
                .into_any_element(),
        ),
        _ => None,
    };
    row()
        .child(
            div()
                .flex_none()
                .h(px(16.))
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
        .line_height(px(16.))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(content: &str, status: TodoStatus) -> Todo {
        Todo {
            content: content.into(),
            status,
            active_form: None,
        }
    }

    #[test]
    fn times_steps_from_running_to_done() {
        use TodoStatus::*;
        let updates = [
            (1_000, vec![todo("a", InProgress), todo("b", Pending)]),
            (4_000, vec![todo("a", InProgress), todo("b", Pending)]),
            (9_000, vec![todo("a", Completed), todo("b", InProgress)]),
            (12_000, vec![todo("a", Completed), todo("b", Completed)]),
        ];
        let s = spans(updates.iter().map(|(at, t)| (*at, t.as_slice())));
        let span = |start, end| Some(Span { start, end });
        assert_eq!(s.get("a").copied(), span(1_000, Some(9_000)));
        assert_eq!(s.get("b").copied(), span(9_000, Some(12_000)));
    }

    #[test]
    fn untimed_without_a_running_update() {
        use TodoStatus::*;
        let updates = [
            (1_000, vec![todo("a", Pending), todo("b", InProgress)]),
            (2_000, vec![todo("a", Completed), todo("b", Pending)]),
            (3_000, vec![todo("a", Completed), todo("b", InProgress)]),
        ];
        let s = spans(updates.iter().map(|(at, t)| (*at, t.as_slice())));
        assert_eq!(s.get("a"), None);
        // Put back, then running again: timed from the second start.
        assert_eq!(
            s.get("b").copied(),
            Some(Span {
                start: 3_000,
                end: None
            })
        );
    }
}
