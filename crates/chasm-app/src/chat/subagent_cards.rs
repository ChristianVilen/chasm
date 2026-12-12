//! A native subagent's cards in the lead's transcript: the handoff at
//! the launch item, and the report where it ended. Both open the agent in
//! the pane.

use chasm_model::{Item, ItemBody, SubagentOutcome};
use chasm_protocol::TimelineRow;
use gpui::{AnyElement, Context, SharedString, div, prelude::*};

use super::ChatView;
use super::model::RowKey;
use crate::style;
use crate::style::Typed as _;

/// What the cards keep between frames.
#[derive(Default)]
pub(super) struct State {}

impl ChatView {
    /// The card of subagent launch item `item` on row `key`, its
    /// transcript shown inline where `open`, as row `ix`.
    pub(super) fn subagent_handoff(
        &mut self,
        key: &RowKey,
        item: &Item,
        open: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = self.render_subagent(key, item, open, ix, cx);
        let Some(task) = (self.launched_subagent(item, cx))
            .filter(|a| a.openable)
            .and_then(|a| a.task)
        else {
            return card;
        };
        div()
            .flex()
            .flex_col()
            .child(card)
            .child(open_agent_link(
                SharedString::from(format!("open-agent-{}", item.id)),
                task,
                cx,
            ))
            .into_any_element()
    }

    /// The card of subagent report `row` on row `key`, as row `ix`. Its
    /// text is the timeline's preview, cut where `row.text_total` says.
    pub(super) fn subagent_report(
        &mut self,
        _key: &RowKey,
        row: &TimelineRow,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &row.item;
        let ItemBody::SubagentReport {
            task,
            title,
            outcome,
            text,
            ..
        } = &item.body
        else {
            return div().into_any_element();
        };
        let line = super::rows::divider(
            subagent_report_text(title, *outcome),
            style::muted(),
            None,
            None,
            self.select_at(ix, 0),
            None,
        );
        let expanded = self.report_expanded(&item.id);
        let opens = (self.find_subagent(task, cx))
            .filter(|a| a.openable)
            .and_then(|a| a.task);
        let cut = row.text_total.is_some();
        let report = text.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let id = item.id.clone();
        let toggle = report.map(|_| {
            div()
                .id(SharedString::from(format!("read-report-{}", item.id)))
                .flex_none()
                .cursor_pointer()
                .ty(style::ty::CAPTION)
                .text_color(style::accent())
                .child(if expanded {
                    "Hide the report"
                } else {
                    "Read the report"
                })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_report(&id, cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .child(line)
            .child(
                div()
                    .flex()
                    .gap(style::space::S12)
                    .children(toggle)
                    .children(opens.map(|task| {
                        open_agent_link(
                            SharedString::from(format!("open-agent-{}", item.id)),
                            task,
                            cx,
                        )
                    })),
            )
            .when_some(report.filter(|_| expanded), |d, report| {
                d.child(div().ty(style::ty::BODY).text_color(style::text()).child(
                    SharedString::from(match cut {
                        true => format!("{report}…"),
                        false => report.to_owned(),
                    }),
                ))
            })
            .into_any_element()
    }
}

/// "See what it did", which opens subagent `task` in the pane.
fn open_agent_link(
    id: SharedString,
    task: chasm_model::TaskId,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .ty(style::ty::CAPTION)
        .text_color(style::accent())
        .child("See what it did")
        .on_click(cx.listener(move |this, _, _, cx| this.open_subagent(task.clone(), cx)))
        .into_any_element()
}

/// The line a subagent's report shows as.
pub(crate) fn subagent_report_text(title: &str, outcome: SubagentOutcome) -> String {
    let ended = match outcome {
        SubagentOutcome::Finished => "finished",
        SubagentOutcome::Failed => "failed",
        SubagentOutcome::Stopped => "stopped",
    };
    match title.trim() {
        "" => format!("Subagent {ended}"),
        title => format!("Subagent {ended} · {title}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagents_report_reads_as_how_it_ended_and_what_it_was_for() {
        assert_eq!(
            subagent_report_text("Audit the auth module", SubagentOutcome::Finished),
            "Subagent finished · Audit the auth module"
        );
        assert_eq!(
            subagent_report_text("  ", SubagentOutcome::Failed),
            "Subagent failed"
        );
        assert_eq!(
            subagent_report_text("Run the suite", SubagentOutcome::Stopped),
            "Subagent stopped · Run the suite"
        );
    }
}
