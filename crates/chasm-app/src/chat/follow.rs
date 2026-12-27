//! The pill back to the transcript's end.
//!
//! Read from above, a pill over the transcript's foot goes back to the end:
//! it names a question waiting there, or says "Jump to bottom". It shows a
//! moment after the reader leaves the end, so a switch of session or a
//! settling layout doesn't flash it, and goes at once on the way back.

use std::time::Duration;

use gpui::{AnyElement, Context, FollowMode, Task, div, prelude::*, px};

use super::ChatView;
use crate::icons::{Icon, covers_ink, icon};
use crate::style;
use crate::style::Typed as _;

/// How long the reader stays off the end before the pill shows.
pub(super) const PILL_DELAY: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct Follow {
    /// The pill is up.
    pill: bool,
    /// Puts the pill up once the reader has been off the end a moment.
    showing: Option<Task<()>>,
}

impl ChatView {
    /// Whether the reader has scrolled up from the transcript's end.
    fn scrolled_up(&self) -> bool {
        let list = &self.list;
        !list.is_following_tail()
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
        let pill = Self::pill(id).on_click(cx.listener(|this, _, _, cx| this.jump_to_bottom(cx)));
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
                .child(covers_ink(pill))
                .into_any_element(),
        )
    }

    fn pill(id: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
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
            .children(crate::dev_control::maybe_target(move || id))
    }

    pub(super) fn new_pill(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.away.row.is_none()
            || !self.shown.new_above.get()
            || self.rewinding()
            || self.find.is_some()
        {
            return None;
        }
        let pill = Self::pill("new-messages")
            .border_color(style::mix(style::accent(), 0.34, style::edge()))
            .child(icon(Icon::ChevronUp, style::icon::I12).text_color(style::accent()))
            .child("New messages")
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(item_ix) = this.away.row {
                    this.cancel_jump();
                    this.list.scroll_to(gpui::ListOffset {
                        item_ix,
                        offset_in_item: px(0.),
                    });
                    cx.notify();
                }
            }));
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(style::space::S12)
                .flex()
                .justify_center()
                .child(covers_ink(pill))
                .into_any_element(),
        )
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
    /// moment, goes the moment they are back, and its click follows the end,
    /// the last row at the view's foot.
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
        // The latest reply's foot, not room left below it, ends the view.
        let foot = cx.update(|window, _| style::r(32.).to_pixels(window.rem_size()));
        let reply = cx.debug_bounds("latest-reply").expect("the reply shows");
        let view = chat.read_with(cx, |c, _| c.list.viewport_bounds());
        let below = view.bottom() - reply.bottom();
        assert!(
            below >= foot && below < foot + px(24.),
            "{below:?} below the reply"
        );
    }
}
