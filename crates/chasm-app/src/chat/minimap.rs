//! The transcript's minimap: a rail of marks on its right edge (`.mmap`)
//! for the user's prompts, approvals, errors and what the find bar
//! found. A click on a mark scrolls to it.
//!
//! Marks sit by their row's place among the transcript's rows, so rows the
//! list hasn't measured have a place too; a long row takes no more of the
//! rail than a short one. They cover the rows loaded so far: a page of
//! earlier rows moves them down. A prompt's mark is lit while any part of
//! its turn is in view.

use chasm_model::{Item, ItemBody, Notice, Request, RunOutcome, ToolOutcome};
use gpui::{
    ClickEvent, Context, ListOffset, MouseButton, Pixels, SharedString, div, prelude::*, px,
    relative,
};

use super::ChatView;
use super::model::RowKey;
use crate::style;

/// Marks closer than this share a place on the rail, as a fraction of it.
const BUCKETS: f32 = 400.;
/// A prompt's mark's tooltip shows this much of the prompt.
const TIP_CHARS: usize = 120;
/// The width of the rail's left lane, for what find found; the other
/// marks take the rest.
const FIND_LANE: Pixels = px(7.);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MarkKind {
    /// A prompt, with the start of its text.
    Prompt(SharedString),
    Approval,
    Error,
}

/// A mark of the rows: what it marks, at which row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    pub row: usize,
    pub kind: MarkKind,
}

/// What a mark of `item`'s row is, if any.
fn kind_of(item: &Item) -> Option<MarkKind> {
    match &item.body {
        ItemBody::UserMessage { text, .. } => {
            // Its words on one line, cut short.
            let mut tip = String::new();
            let mut chars = text
                .split_whitespace()
                .flat_map(|w| std::iter::once(' ').chain(w.chars()))
                .skip(1);
            tip.extend(chars.by_ref().take(TIP_CHARS));
            if chars.next().is_some() {
                tip.push('…');
            }
            Some(MarkKind::Prompt(tip.into()))
        }
        ItemBody::Request {
            req: Request::Approval { .. },
            ..
        } => Some(MarkKind::Approval),
        _ if failed(item) => Some(MarkKind::Error),
        _ => None,
    }
}

/// Whether `item` reports something failing, as opposed to stopping.
pub(super) fn failed(item: &Item) -> bool {
    match &item.body {
        ItemBody::ToolCall {
            result: Some(r), ..
        }
        | ItemBody::Subagent {
            result: Some(r), ..
        } => r.outcome == ToolOutcome::Error,
        ItemBody::Notice { notice } => match notice {
            Notice::Error { .. } | Notice::SignedOut {} => true,
            Notice::RunEnded { outcome } => match outcome {
                RunOutcome::Exited { status, signal } => {
                    status.is_some_and(|s| s != 0) || signal.is_some()
                }
                RunOutcome::Interrupted { .. } | RunOutcome::SpawnFailed { .. } => true,
                // Chasm stopped it to start it again.
                RunOutcome::Restarted {} => false,
            },
            _ => false,
        },
        _ => false,
    }
}

impl ChatView {
    /// The rows' marks, in row order; a run of tool calls is marked
    /// failed if any of its calls is.
    pub(super) fn marks(&self, cx: &gpui::App) -> Vec<Mark> {
        let hub = self.hub.read(cx);
        let mut out = Vec::new();
        for (row, r) in self.rows.iter().enumerate() {
            let (scope, ids): (_, Vec<_>) = match &r.key {
                RowKey::Item(scope, id) => (scope, vec![id]),
                RowKey::Run(scope, _) => (scope, r.members.iter().collect()),
                _ => continue,
            };
            let Some(view) = self.view(hub, scope) else {
                continue;
            };
            let kinds = ids.iter().filter_map(|id| kind_of(&view.get(id)?.item));
            // A run's open calls mark their own rows.
            let kind = match &r.key {
                RowKey::Run(..) if self.model.is_open(&r.key) && ids.len() > 1 => None,
                _ => kinds.into_iter().next(),
            };
            if let Some(kind) = kind {
                out.push(Mark { row, kind });
            }
        }
        out
    }

    /// The rail of marks over the transcript's right edge, when there is
    /// more to mark than a lone prompt.
    pub(super) fn render_minimap(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let prompts: Vec<usize> = (self.marks.iter())
            .filter(|m| matches!(m.kind, MarkKind::Prompt(_)))
            .map(|m| m.row)
            .collect();
        let hits = self.find.as_ref().map_or(&[][..], |f| &f.hits[..]);
        let others = self.marks.len() - prompts.len();
        if prompts.len() < 2 && others == 0 && hits.is_empty() {
            return None;
        }
        let rows = self.rows.len().max(1) as f32;
        let at = |row: usize| (row as f32 + 0.5) / rows;
        let bucket = |row: usize| (at(row) * BUCKETS) as i32;
        let (first, last) = self.rows_in_view().unwrap_or((usize::MAX, 0));
        let turns = prompts.len();
        let mut ticks = Vec::new();

        // What was found, in a lane of its own on the left; the current
        // match over the others.
        let current = self.find.as_ref().and_then(|f| f.current);
        let mut seen = None;
        for (ix, hit) in hits.iter().enumerate() {
            let b = bucket(hit.row);
            if seen == Some(b) && current != Some(ix) {
                continue;
            }
            seen = Some(b);
            let on = current == Some(ix);
            let color = if on {
                style::wait()
            } else {
                style::alpha(style::wait(), 0.55)
            };
            ticks.push(
                tick(("find-mark", ix), at(hit.row), FIND_LANE, false)
                    .child(bar(if on { 7. } else { 5. }, 2., color, false))
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.go_to_match(ix, cx)),
                    )
                    .into_any_element(),
            );
        }

        let mut seen = std::collections::HashSet::new();
        let mut turn = 0;
        for (ix, mark) in self.marks.iter().enumerate() {
            let is_prompt = matches!(mark.kind, MarkKind::Prompt(_));
            turn += usize::from(is_prompt);
            if !seen.insert((bucket(mark.row), std::mem::discriminant(&mark.kind))) {
                continue;
            }
            let row = mark.row;
            let (color, tip): (gpui::Rgba, SharedString) = match &mark.kind {
                MarkKind::Prompt(text) => {
                    // Lit while any part of its turn, up to the next
                    // prompt, is in view.
                    let end = prompts.get(turn).copied().unwrap_or(self.rows.len());
                    let lit = row <= last && end > first;
                    let color = if lit { style::muted() } else { style::edge() };
                    (color, format!("{text}\nTurn {turn} of {turns}").into())
                }
                MarkKind::Approval => (style::wait(), "Approval".into()),
                MarkKind::Error => (style::fail(), "Error".into()),
            };
            ticks.push(
                tick(("mark", ix), at(row), px(18.) - FIND_LANE, true)
                    .group("mark")
                    .child(bar(9., 3., color, is_prompt))
                    .tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.list.scroll_to(ListOffset {
                            item_ix: row,
                            offset_in_item: px(0.),
                        });
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }

        Some(
            div()
                .id("minimap")
                .absolute()
                .top(style::space::S12)
                .bottom(style::space::S12 + super::FADE)
                .right(style::space::S16)
                .w(px(18.))
                // A press on the rail doesn't start a selection.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(ticks),
        )
    }
}

/// A mark's hit area, `at` of the way down the rail and `width` wide, on
/// its right edge, or its left with `right` unset. The topmost of marks
/// that overlap takes a click.
fn tick(
    id: impl Into<gpui::ElementId>,
    at: f32,
    width: Pixels,
    right: bool,
) -> gpui::Stateful<gpui::Div> {
    let tick = div()
        .id(id)
        .absolute()
        .top(relative(at))
        .mt(px(-5.5))
        .h(px(11.))
        .w(width)
        .flex()
        .items_center()
        .occlude()
        .cursor_pointer();
    if right {
        tick.right_0().justify_end().pr(px(2.))
    } else {
        tick.left_0()
    }
}

/// A mark's bar, `width` by `height`; a prompt's widens and brightens
/// under the pointer (`.tk:hover`).
fn bar(width: f32, height: f32, color: gpui::Rgba, grows: bool) -> gpui::Div {
    div()
        .w(px(width))
        .h(px(height))
        .rounded(px(2.))
        .bg(color)
        .when(grows, |d| {
            d.group_hover("mark", |s| s.w(px(15.)).bg(style::strong()))
        })
}

#[cfg(test)]
mod tests {
    use chasm_model::{ItemId, ItemStatus, ScopeId, ToolKind, ToolResult};

    use super::*;

    fn item(body: ItemBody) -> Item {
        Item {
            id: ItemId::user("i"),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 0,
            body,
        }
    }

    #[test]
    fn errors_are_failures_not_stops() {
        let tool = |outcome| {
            item(ItemBody::ToolCall {
                tool: ToolKind::Bash,
                name: "Bash".into(),
                input: serde_json::Value::Null,
                result: Some(ToolResult {
                    outcome,
                    preview: String::new(),
                    full: None,
                    patch: Vec::new(),
                }),
            })
        };
        assert!(failed(&tool(ToolOutcome::Error)));
        assert!(!failed(&tool(ToolOutcome::Interrupted)));
        let ended = |outcome| {
            item(ItemBody::Notice {
                notice: Notice::RunEnded { outcome },
            })
        };
        assert!(failed(&ended(RunOutcome::Exited {
            status: Some(1),
            signal: None
        })));
        assert!(!failed(&ended(RunOutcome::Exited {
            status: Some(0),
            signal: None
        })));
        assert!(!failed(&item(ItemBody::Notice {
            notice: Notice::Interrupted {},
        })));
    }
}
