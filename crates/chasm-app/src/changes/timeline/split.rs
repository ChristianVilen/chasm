//! The line under the timeline, dragged to give the list more of the
//! panel or less. A double-click goes back to the usual most it takes.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Bounds, CursorStyle, DragMoveEvent, EmptyView, EntityId, MouseUpEvent};

use super::*;
use crate::display_blob::thousandths;

/// The line's grab area across, in pixels.
const GRAB: f32 = 9.;
/// The least the list is dragged to, and the least it leaves the rest of
/// the panel, in design pixels.
const LEAST: f32 = 86.;
const LEAST_REST: f32 = 260.;

/// A drag of the line of the panel `0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::changes) struct HistoryDrag(EntityId);

/// What the line keeps between frames.
#[derive(Default)]
pub(super) struct Split {
    /// The list's share of the panel while the line is dragged.
    dragged: Option<f32>,
    /// Where the line was pressed, and the list's height then.
    pressed: Option<(Pixels, Pixels)>,
    list: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Where the list is to be scrolled at the next frame, in design
    /// pixels from the top.
    pub(super) scroll_to: Option<f32>,
}

impl ChangesView {
    /// The most of the panel's height the list takes.
    pub(super) fn timeline_share(&self) -> f32 {
        let kept = || Some(f32::from(self.timeline_share?.min(1000)) / 1000.);
        self.timeline
            .split
            .dragged
            .or_else(kept)
            .unwrap_or(match self.wide() {
                true => SHARE_WIDE,
                false => SHARE,
            })
    }

    /// Notes where the list is as it is laid out.
    pub(super) fn note_list(
        &self,
    ) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let list = self.timeline.split.list.clone();
        move |children, _, _| {
            if let Some(bounds) = children.first() {
                list.set(Some(*bounds));
            }
        }
    }

    /// The grab area over the list's bottom border.
    pub(super) fn timeline_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let dragging = self.timeline.split.dragged.is_some();
        let group = SharedString::from(format!("changes-history-line-{}", cx.entity_id()));
        div()
            .id("changes-history-line")
            .group(group.clone())
            .debug_selector(|| "changes-history-line".into())
            .absolute()
            .occlude()
            .left_0()
            .right_0()
            .bottom(px(-(GRAB - 1.) / 2.))
            .h(px(GRAB))
            .flex()
            .flex_col()
            .justify_center()
            .cursor(CursorStyle::ResizeUpDown)
            .child(div().h(px(1.)).w_full().map(|line| match dragging {
                true => line.bg(style::stripe()),
                false => line.group_hover(group, |s| s.bg(style::stripe())),
            }))
            .children(crate::dev_control::maybe_target(|| "changes-history-line"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.timeline.split.dragged = None;
                    this.timeline.split.pressed = None;
                    if event.click_count == 2 {
                        this.timeline_share = None;
                        this.store_prefs(cx);
                    } else if let Some(list) = this.timeline.split.list.get() {
                        this.timeline.split.pressed = Some((event.position.y, list.size.height));
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release_history_line))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release_history_line))
            .on_drag(HistoryDrag(cx.entity_id()), |_, _, _, cx| {
                cx.new(|_| EmptyView)
            })
            .into_any_element()
    }

    /// Follows a drag of the line.
    pub(in crate::changes) fn drag_history_line(
        &mut self,
        event: &DragMoveEvent<HistoryDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if *event.drag(cx) == HistoryDrag(cx.entity_id()) {
            self.move_history_line(event.event.position.y, window.rem_size(), cx);
        }
    }

    fn move_history_line(&mut self, y: Pixels, rem: Pixels, cx: &mut Context<Self>) {
        let room = self.panel_size.get().height;
        let Some((from, height)) = self.timeline.split.pressed.filter(|_| room > px(0.)) else {
            return;
        };
        let least = style::r(LEAST).to_pixels(rem);
        let most = (room - style::r(LEAST_REST).to_pixels(rem)).max(least);
        let share = (height + (y - from)).clamp(least, most) / room;
        self.timeline.release();
        self.timeline.split.dragged = Some(share);
        cx.notify();
    }

    /// Lets go of the line, keeping the share it was dragged to. A quick
    /// drag may have been told of no move.
    fn release_history_line(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.timeline.split.pressed.is_none() {
            return;
        }
        if cx.has_active_drag() {
            self.move_history_line(event.position.y, window.rem_size(), cx);
        }
        self.timeline.split.pressed = None;
        if let Some(share) = self.timeline.split.dragged.take() {
            self.timeline_share = Some(thousandths(share));
            self.store_prefs(cx);
        }
        cx.notify();
    }
}
