//! The agent's task list in [`LiveState::todos`](crate::LiveState::todos),
//! with each step timed by the evidence that changed it.
//!
//! A step starts its time when it goes in progress and ends it when it goes
//! from there to completed. One completed without being seen in progress
//! has no time, one in progress again after completing restarts, and one
//! put back to pending loses its time. A list written whole keeps the times
//! of the steps it carries over, matched by their text.

use crate::event::TodoOp;
use crate::item::{Todo, TodoStatus};
use crate::live::LiveTodo;

pub(super) fn apply(list: &mut Vec<LiveTodo>, op: TodoOp, at_ms: i64) {
    match op {
        TodoOp::Replace { todos } => {
            let mut old = std::mem::take(list);
            for todo in todos {
                let step = match old.iter().position(|o| o.content == todo.content) {
                    Some(ix) => {
                        let mut step = old.remove(ix);
                        step.id = None;
                        step.active_form = todo.active_form;
                        step
                    }
                    None => fresh(None, todo.content, todo.active_form),
                };
                list.push(step);
                set_status(list.last_mut().unwrap(), todo.status, at_ms);
            }
        }
        TodoOp::Create { id, todo } => {
            let Todo {
                content,
                status,
                active_form,
            } = todo;
            let step = match list.iter().position(|s| s.id.as_ref() == Some(&id)) {
                // Seen again, such as a create a later run reports once more.
                Some(ix) if list[ix].content == content => return,
                // A new list that numbers its tasks from the start again.
                Some(ix) => {
                    list[ix] = fresh(Some(id), content, active_form);
                    &mut list[ix]
                }
                None => {
                    list.push(fresh(Some(id), content, active_form));
                    list.last_mut().unwrap()
                }
            };
            set_status(step, status, at_ms);
        }
        TodoOp::Update {
            id,
            content,
            status,
            active_form,
        } => {
            // A step from before chasm saw the list can't be shown without
            // its text.
            let Some(step) = list.iter_mut().find(|s| s.id.as_ref() == Some(&id)) else {
                return;
            };
            if let Some(content) = content {
                step.content = content;
            }
            if active_form.is_some() {
                step.active_form = active_form;
            }
            if let Some(status) = status {
                set_status(step, status, at_ms);
            }
        }
        TodoOp::Delete { id } => list.retain(|s| s.id.as_ref() != Some(&id)),
    }
}

fn fresh(id: Option<String>, content: String, active_form: Option<String>) -> LiveTodo {
    LiveTodo {
        id,
        content,
        status: TodoStatus::Pending,
        active_form,
        started_ms: None,
        ended_ms: None,
    }
}

fn set_status(step: &mut LiveTodo, status: TodoStatus, at_ms: i64) {
    match status {
        TodoStatus::InProgress => {
            if step.started_ms.is_none() || step.ended_ms.is_some() {
                step.started_ms = Some(at_ms);
                step.ended_ms = None;
            }
        }
        TodoStatus::Completed => {
            if step.started_ms.is_some() && step.ended_ms.is_none() {
                step.ended_ms = Some(at_ms);
            }
        }
        TodoStatus::Pending => {
            step.started_ms = None;
            step.ended_ms = None;
        }
    }
    step.status = status;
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

    fn replace(list: &mut Vec<LiveTodo>, at: i64, todos: &[(&str, TodoStatus)]) {
        let todos = todos.iter().map(|(c, s)| todo(c, *s)).collect();
        apply(list, TodoOp::Replace { todos }, at);
    }

    fn times(list: &[LiveTodo]) -> Vec<(&str, Option<i64>, Option<i64>)> {
        list.iter()
            .map(|s| (s.content.as_str(), s.started_ms, s.ended_ms))
            .collect()
    }

    use TodoStatus::{Completed, InProgress, Pending};

    #[test]
    fn steps_are_timed_from_running_to_done() {
        let mut list = Vec::new();
        replace(&mut list, 1, &[("a", InProgress), ("b", Pending)]);
        replace(&mut list, 5, &[("a", Completed), ("b", InProgress)]);
        replace(&mut list, 9, &[("a", Completed), ("b", Completed)]);
        assert_eq!(
            times(&list),
            [("a", Some(1), Some(5)), ("b", Some(5), Some(9))]
        );
    }

    #[test]
    fn a_step_never_seen_running_has_no_time() {
        let mut list = Vec::new();
        replace(&mut list, 1, &[("a", Pending)]);
        replace(&mut list, 5, &[("a", Completed)]);
        assert_eq!(times(&list), [("a", None, None)]);
    }

    #[test]
    fn running_again_restarts_and_pending_clears() {
        let mut list = Vec::new();
        replace(&mut list, 1, &[("a", InProgress), ("b", InProgress)]);
        replace(&mut list, 2, &[("a", InProgress), ("b", Completed)]);
        replace(&mut list, 3, &[("a", Pending), ("b", InProgress)]);
        assert_eq!(times(&list), [("a", None, None), ("b", Some(3), None)]);
    }

    #[test]
    fn task_tools_create_update_and_delete_by_id() {
        let mut list = Vec::new();
        let create = |id: &str, c: &str| TodoOp::Create {
            id: id.into(),
            todo: todo(c, Pending),
        };
        apply(&mut list, create("1", "write tests"), 1);
        apply(&mut list, create("2", "ship it"), 2);
        apply(&mut list, create("1", "write tests"), 3);
        apply(&mut list, create("3", "tidy"), 3);
        apply(&mut list, create("3", "tidy up"), 3);
        let update = |id: &str, status| TodoOp::Update {
            id: id.into(),
            content: None,
            status: Some(status),
            active_form: Some("Writing".into()),
        };
        apply(&mut list, update("1", InProgress), 4);
        apply(&mut list, update("1", Completed), 6);
        apply(&mut list, update("9", InProgress), 7);
        assert_eq!(
            times(&list),
            [
                ("write tests", Some(4), Some(6)),
                ("ship it", None, None),
                ("tidy up", None, None)
            ]
        );
        assert_eq!(list[0].active_form.as_deref(), Some("Writing"));
        apply(&mut list, TodoOp::Delete { id: "1".into() }, 8);
        assert_eq!(
            times(&list),
            [("ship it", None, None), ("tidy up", None, None)]
        );
    }
}
