//! Where the transcript is held while it isn't simply following its end.
//!
//! A prompt the user sends is pinned near the top of the view once its row
//! arrives, with room left below the rows for the reply to fill. When the
//! reply reaches the bottom the list follows its tail again, from where it
//! already stands. Scrolling up lets the pin go, and back at the end,
//! before the reply has filled the view, the prompt is held again.
//!
//! Read from above, a pill over the transcript's foot goes back to the end:
//! it names a question waiting there, or says "Jump to bottom". It shows a
//! moment after the reader leaves the end, so a switch of session or a
//! settling layout doesn't flash it, and goes at once on the way back.

use std::time::Duration;

use gpui::{AnyElement, Context, FollowMode, ListOffset, Pixels, Task, div, prelude::*, px};

use chasm_model::{ItemId, ScopeId};

use super::ChatView;
use super::model::RowKey;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// How long the reader stays off the end before the pill shows.
pub(super) const PILL_DELAY: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct Follow {
    sent: Sent,
    /// The room left below the rows for the sent prompt's reply.
    room: Pixels,
    /// The pill is up.
    pill: bool,
    /// Puts the pill up once the reader has been off the end a moment.
    showing: Option<Task<()>>,
}

#[derive(Default, Clone, PartialEq, Debug)]
enum Sent {
    #[default]
    None,
    /// A prompt was sent and its row hasn't arrived: the newest prompt row
    /// as it was then.
    Awaiting(Option<RowKey>),
    /// The sent prompt's row, held near the top of the view.
    Pinned(RowKey),
    /// The sent prompt's row, let go by scrolling up, while the room left
    /// below it isn't filled yet: back at the end it is held again.
    Loose(RowKey),
}

impl ChatView {
    /// The user sent a prompt: the transcript follows its end until the
    /// prompt's row arrives, and then holds it near the top.
    pub(super) fn await_sent(&mut self) {
        let newest = self.newest_prompt(&self.minimap.prompts);
        self.follow.sent = Sent::Awaiting(newest.map(|ix| self.rows[ix].key.clone()));
    }

    /// The last row of a prompt, of the user messages at `prompts` and the
    /// prompts on their way.
    fn newest_prompt(&self, prompts: &[usize]) -> Option<usize> {
        let on_the_way = self.rows.iter().rposition(|r| match &r.key {
            RowKey::Item(ScopeId::Main {}, id) => {
                self.sent.iter().any(|p| ItemId::for_action(p.id) == *id)
            }
            _ => false,
        });
        on_the_way.max(prompts.last().copied())
    }

    /// After the rows are synced: pins the sent prompt once its row is in,
    /// unless the reader has scrolled away from the end meanwhile.
    pub(super) fn pin_sent(&mut self, prompts: &[usize]) {
        let Sent::Awaiting(before) = &self.follow.sent else {
            return;
        };
        if !self.list.is_following_tail() {
            self.follow.sent = Sent::None;
            return;
        }
        let Some(ix) = self.newest_prompt(prompts) else {
            return;
        };
        let key = self.rows[ix].key.clone();
        if before.as_ref() == Some(&key) {
            return;
        }
        // Out of tail mode the list doesn't take itself back to the end
        // while it sits at the end of the room left below the rows.
        self.list.set_follow_mode(FollowMode::Normal);
        self.list.scroll_to(self.prompt_offset(ix));
        self.follow.sent = Sent::Pinned(key);
    }

    /// Before the list lays out: holds the pinned prompt in place and says
    /// how much room the list leaves below its rows, at least `end`.
    pub(super) fn place_sent(&mut self, end: Pixels) -> Pixels {
        let (key, mut pinned) = match &self.follow.sent {
            Sent::Pinned(key) => (key.clone(), true),
            Sent::Loose(key) => (key.clone(), false),
            _ => return end,
        };
        let ix = self.rows.iter().position(|r| r.key == key);
        let Some(ix) = ix.filter(|_| !self.rewinding() && !self.jumping()) else {
            if pinned {
                self.loosen();
            }
            self.follow.sent = Sent::None;
            return end;
        };
        let pin = self.prompt_offset(ix);
        let top = self.list.logical_scroll_top();
        if pinned && (top.item_ix, top.offset_in_item) < (pin.item_ix, pin.offset_in_item) {
            // The reader scrolled up.
            self.loosen();
            pinned = false;
        } else if !pinned && self.list.is_following_tail() {
            // Back at the end, which the room puts where the pin was.
            self.list.set_follow_mode(FollowMode::Normal);
            self.follow.sent = Sent::Pinned(key);
            pinned = true;
        }
        let viewport = self.list.viewport_bounds().size.height;
        // Rows not measured, or above the view's top, count for nothing,
        // which leaves too much room rather than too little: what is in
        // view stays where it is.
        let below: Pixels = (ix..self.rows.len())
            .filter_map(|ix| self.list.bounds_for_item(ix))
            .map(|b| b.size.height)
            .sum();
        // The list draws no rows when its padding is the view's height.
        let mut room = (viewport - (below - pin.offset_in_item)).min(viewport - px(1.));
        if !pinned {
            // The reply only grows into the room left for it.
            room = room.min(self.follow.room);
        }
        if viewport > px(0.) && room <= end {
            // The reply fills the view: following the tail from here moves
            // nothing that its growth wouldn't.
            self.follow.sent = Sent::None;
            if pinned {
                self.list.set_follow_mode(FollowMode::Tail);
            }
            return end;
        }
        if pinned && top != pin {
            self.list.scroll_to(pin);
        }
        self.follow.room = room;
        room.max(end)
    }

    /// Lets go of the pinned prompt where the view is, in tail mode, so
    /// scrolling back to the end follows it again. The room below stays.
    fn loosen(&mut self) {
        if let Sent::Pinned(key) = &self.follow.sent {
            self.follow.sent = Sent::Loose(key.clone());
        }
        let top = self.list.logical_scroll_top();
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to(top);
    }

    /// Whether a sent prompt is held near the top of the view.
    #[cfg(test)]
    pub(super) fn pinned(&self) -> bool {
        matches!(self.follow.sent, Sent::Pinned(_))
    }

    /// Whether the reader has scrolled up from the transcript's end.
    fn scrolled_up(&self) -> bool {
        let list = &self.list;
        !matches!(self.follow.sent, Sent::Pinned(_))
            && !list.is_following_tail()
            && list.logical_scroll_top().item_ix < list.item_count()
            && list.max_offset_for_scrollbar().y > px(0.)
            && list.is_scrolled_to_end() != Some(true)
    }

    /// Before the pill is drawn: hides it at once at the end, and puts it
    /// up a moment after the reader leaves the end.
    pub(super) fn settle_pill(&mut self, cx: &mut Context<Self>) {
        let up = self.scrolled_up();
        let follow = &mut self.follow;
        if !up {
            follow.pill = false;
            follow.showing = None;
            return;
        }
        if follow.pill || follow.showing.is_some() {
            return;
        }
        follow.showing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PILL_DELAY).await;
            this.update(cx, |this, cx| {
                this.follow.showing = None;
                this.follow.pill = true;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Takes the transcript to its end and follows it from there.
    pub(super) fn jump_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.cancel_jump();
        self.follow.pill = false;
        self.follow.showing = None;
        self.list.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    /// Over the transcript's foot while the user reads above its end: it
    /// names an open question the transcript draws below, if one waits,
    /// and goes back to the end.
    pub(super) fn jump_pill(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.follow.pill {
            return None;
        }
        // Unmeasured rows lie past what the list laid out, below it.
        let asked = (self.asked_rows(cx).pop())
            .is_some_and(|(ix, _)| self.list.item_is_below_viewport(ix) != Some(false));
        let id = if asked {
            "question-waiting"
        } else {
            "jump-to-bottom"
        };
        let pill = div()
            .id(id)
            .debug_selector(move || id.into())
            .occlude()
            .relative()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .h(style::height::H26)
            .pl(style::space::S8)
            .pr(style::space::S10)
            .rounded(style::radius::R6)
            .bg(style::panel2())
            .border_1()
            .shadow(vec![chasm_ui::shadow(
                gpui::black().opacity(0.45),
                6.,
                18.,
                0.,
            )])
            .ty(style::ty::LABEL)
            .text_color(style::text())
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .on_click(cx.listener(|this, _, _, cx| this.jump_to_bottom(cx)))
            .children(crate::dev_control::maybe_target(move || id));
        let pill = match asked {
            true => pill
                .border_color(style::mix(style::ask(), 0.34, style::edge()))
                .child(icon(Icon::StatusAsk, style::icon::I12).text_color(style::ask()))
                .child("Question waiting")
                .child(div().text_color(style::faint()).child("·"))
                .child(div().text_color(style::ask()).child("Jump")),
            false => pill
                .border_color(style::edge())
                .child(icon(Icon::ChevronDown, style::icon::I12).text_color(style::muted()))
                .child("Jump to bottom"),
        };
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(style::space::S12)
                .flex()
                .justify_center()
                .child(pill)
                .into_any_element(),
        )
    }

    /// Where the list's top goes to hold prompt row `ix` near the top of
    /// the view, as a jump to it from the minimap does.
    fn prompt_offset(&self, ix: usize) -> ListOffset {
        let gap = self.rows.get(ix).map_or(px(0.), |r| {
            super::rows::row_gap(r.gap).to_pixels(chasm_ui::tokens::REM * self.zoom)
        });
        ListOffset {
            item_ix: ix,
            offset_in_item: (gap - super::minimap::JUMP_MARGIN).max(px(0.)),
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point};

    use super::super::find::tests::frames;
    use super::super::tests::{live, mount_split, serve_live};
    use super::*;

    fn advance(cx: &mut VisualTestContext, ms: u64) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    }

    fn scroll(chat: &gpui::Entity<ChatView>, cx: &mut VisualTestContext, dy: f32) {
        let over = chat.read_with(cx, |chat, _| chat.list.viewport_bounds().center());
        cx.simulate_event(ScrollEvent {
            position: over,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        frames(cx);
    }

    /// The pill shows only after the reader has been off the end for a
    /// moment, goes the moment they are back, and its click follows the end.
    #[gpui::test]
    fn the_jump_pill_waits_to_show_and_goes_at_once(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, vec![(1, live(0, ""))], 0);
        super::super::find::tests::serve(cx, super::super::find::tests::turns(0, 30, &[]), None);
        let chat = chats[0].clone();
        let pill = |cx: &mut VisualTestContext| cx.debug_bounds("jump-to-bottom");
        assert!(pill(cx).is_none());

        scroll(&chat, cx, 600.);
        assert!(!chat.read_with(cx, |c, _| c.list.is_following_tail()));
        advance(cx, PILL_DELAY.as_millis() as u64 - 10);
        assert!(pill(cx).is_none(), "the pill showed before its delay");
        advance(cx, 10);
        assert!(pill(cx).is_some(), "the pill didn't show");

        // Back at the end, it goes in the same frame.
        scroll(&chat, cx, -10_000.);
        assert!(pill(cx).is_none(), "the pill stayed at the end");

        // Off the end and back within the delay, it never shows.
        scroll(&chat, cx, 600.);
        advance(cx, 50);
        scroll(&chat, cx, -10_000.);
        advance(cx, 500);
        assert!(pill(cx).is_none(), "a brief leave showed the pill");

        scroll(&chat, cx, 600.);
        advance(cx, 200);
        let bounds = pill(cx).expect("no pill");
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        frames(cx);
        assert!(chat.read_with(cx, |c, _| c.list.is_following_tail()));
        assert!(pill(cx).is_none());
    }
}
