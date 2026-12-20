//! A watch's finding card: what one check found, with each item's
//! evidence and the link read from its record.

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
            .child(ui::card_title().child(format!(
                "{} · {}",
                card.title,
                matches_label(found(card))
            )))
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(clock(card.at_ms, crate::sidebar::now_ms())),
            );
        let shown = shown_items(card, self.findings.is_expanded(id));
        let items = card.items.iter().take(shown).enumerate().map(|(n, item)| {
            // chasmd keeps only HTTP(S) links; anything else opens nothing.
            let web = |url: &&String| url.starts_with("https://") || url.starts_with("http://");
            let link = item.link.as_ref().filter(web).cloned().map(|url| {
                ui::text_button(format!("finding-{}-link-{n}", id.0), "View listing", true)
                    .on_click(move |_, _, cx| crate::dev_control::open_url(&url, cx))
            });
            div()
                .flex()
                .items_start()
                .gap(style::space::S8)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(style::strong())
                                .child(item.summary.clone()),
                        )
                        .child(
                            div()
                                .ty(style::ty::CAPTION)
                                .text_color(style::muted())
                                .child(item.reason.clone()),
                        ),
                )
                .children(link)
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
                            format!("and {rest} more"),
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
