//! The line at the left edge of a pane that is dragged to size it: the
//! strip that takes the mouse, and the line it draws.

use gpui::{CursorStyle, Div, SharedString, Stateful, div, prelude::*, px};

use crate::style;

/// How wide the strip is: the 1 px line and 4 px to either side of it, as
/// a split's divider.
const GRAB: f32 = 9.;

/// The strip named `id`, centred on the line: a child of the pane, which leaves it a
/// transparent 1 px left border: a border paints over its element's
/// children. The line lightens under the pointer and while `dragging`.
pub fn side_line(id: &'static str, dragging: bool) -> Stateful<Div> {
    let group = SharedString::from(id);
    div()
        .id(id)
        .debug_selector(|| id.to_owned())
        .group(group.clone())
        .absolute()
        .occlude()
        .top_0()
        .bottom_0()
        .w(px(GRAB))
        .flex()
        .left(px(-1. - (GRAB - 1.) / 2.))
        .justify_center()
        .cursor(CursorStyle::ResizeLeftRight)
        .child(
            div()
                .w(px(1.))
                .h_full()
                .bg(if dragging {
                    style::stripe()
                } else {
                    style::border()
                })
                .group_hover(group, |s| s.bg(style::stripe())),
        )
        .children(crate::dev_control::maybe_target(|| id))
}
