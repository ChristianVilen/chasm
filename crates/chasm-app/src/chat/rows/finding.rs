//! A watch's finding card: what one check found, with each item's
//! evidence.

use chasm_protocol::{Action, FindingId};

use super::*;
use crate::actions::Busy;
use crate::chat::findings::{found, matches_label, shown_items, stoppable};
use crate::chat::heartbeats::clock;

impl ChatView {
    pub(in crate::chat::rows) fn finding_card(
        &self,
        id: FindingId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(card) = self.findings.get(id) else {
            return div().into_any_element();
        };
        let tone = style::accent();
        let head = ui::card_head(Icon::Search, tone)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(style::space::S8)
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::strong())
                            .child(card.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            // The card head's text is BODY.
                            .ty_beside(style::ty::LABEL, style::ty::BODY, cx)
                            .text_color(style::muted())
                            .child(matches_label(card)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(clock(card.at_ms, crate::sidebar::now_ms())),
            );
        let shown = shown_items(card, self.findings.is_expanded(id));
        let items = card.items.iter().take(shown).map(|item| {
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(style::strong())
                        .child(item.summary.clone()),
                )
                .when(!item.reason.is_empty(), |d| {
                    d.child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::muted())
                            .child(item.reason.clone()),
                    )
                })
        });
        let rest = found(card).saturating_sub(shown);
        let body = div()
            .flex()
            .flex_col()
            .gap(style::space::S8)
            .px(style::space::S14)
            .pb(style::space::S10)
            .children(items)
            .when(rest > 0, |b| {
                b.child(
                    div().flex().child(
                        ui::text_button(
                            format!("finding-{}-more", id.0),
                            format!("Show {rest} more"),
                            true,
                        )
                        .debug_selector(move || format!("finding-{}-more", id.0))
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.expand_finding(id, cx);
                            },
                        )),
                    ),
                )
            });
        let watches = self.live_ref(cx).map_or(&[][..], |l| &l.watches[..]);
        let stop = stoppable(card, watches).then(|| {
            let (session, watch) = (self.session, card.watch.clone());
            let busy = Busy::Watch(session, watch.clone());
            let enabled = self.mode == crate::chat::Mode::Active
                && self.hub.read(cx).state().can_act()
                && !self.actions.read(cx).is_busy(&busy);
            ui::text_button(format!("finding-{}-stop", id.0), "Stop watch", enabled)
                .debug_selector(move || format!("finding-{}-stop", id.0))
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let action = Action::StopWatch {
                            session,
                            watch: watch.clone(),
                        };
                        let busy = busy.clone();
                        this.actions.update(cx, |a, cx| a.act(busy, action, cx));
                    }))
                })
        });
        let card = ui::card(tone)
            .debug_selector(move || format!("finding-{}", id.0))
            .child(head)
            .child(body)
            .children(stop.map(|stop| ui::card_foot(true).child(stop)));
        centered(column().child(card)).into_any_element()
    }
}
