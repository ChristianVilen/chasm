//! The line between the tree of changed files and the diff under it.
//!
//! Until it is dragged, the tree takes the height of its rows up to a
//! dozen, at most a third of the panel. Dragging the line gives the tree a
//! share of the room under the panel's header instead, [`TreeShare`],
//! which every panel shares and chasmd keeps under the `changes_tree_share`
//! key of the `display` blob beside the text size; a double-click on the
//! line goes back to the automatic height. Whatever the share, the tree
//! keeps a few rows, the diff a few lines, and the tree is never taller
//! than its rows.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Bounds, CursorStyle, DragMoveEvent, EmptyView, EntityId, Global, MouseUpEvent};
use serde_json::{Map, Value};

use super::*;

/// A row of the tree, in design pixels.
pub(super) const ROW: f32 = 22.;
/// The tree's padding above and below its rows, in design pixels.
const PAD: f32 = 4.;
/// The line of hidden test files under the rows, in design pixels.
const HIDDEN_LINE: f32 = 24.;
/// The rows the tree keeps however far up the line is dragged.
const LEAST_ROWS: f32 = 3.;
/// The room the diff keeps however far down the line is dragged, in
/// design pixels: its file's header and a few lines.
const LEAST_DIFF: f32 = 160.;
/// The line's grab area across, in pixels: the line and 4 px either side
/// of it, as a split's divider.
const GRAB: f32 = 9.;
/// The key of the `display` blob the chosen share is kept under.
const SHARE_KEY: &str = "changes_tree_share";

/// The tree's share of the room under the changes panel's header as last
/// dragged, in thousandths; `None` for the automatic height. One for
/// every panel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TreeShare(pub Option<u16>);

impl Global for TreeShare {}

impl TreeShare {
    fn of(share: f32) -> Self {
        Self(Some((share.clamp(0., 1.) * 1000.).round() as u16))
    }

    fn get(self) -> Option<f32> {
        self.0.map(|s| f32::from(s.min(1000)) / 1000.)
    }

    /// The share kept in a `display` blob; none when it has none or isn't
    /// readable.
    pub fn parse(blob: Option<&str>) -> Self {
        let share = blob
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
            .and_then(|v| v.get(SHARE_KEY)?.as_u64())
            .and_then(|s| u16::try_from(s).ok())
            .filter(|s| *s <= 1000);
        Self(share)
    }

    /// `blob` with this share in it, none for the automatic height, and
    /// the rest kept; `None` if `blob` isn't a JSON object, which it would
    /// lose.
    pub fn patch(self, blob: Option<&str>) -> Option<String> {
        let mut root = match blob {
            None => Map::new(),
            Some(b) => match serde_json::from_str::<Value>(b).ok()? {
                Value::Object(root) => root,
                _ => return None,
            },
        };
        match self.0 {
            None => root.remove(SHARE_KEY),
            Some(s) => root.insert(SHARE_KEY.into(), s.into()),
        };
        Some(Value::Object(root).to_string())
    }
}

/// A drag of the line of the panel `0`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LineDrag(EntityId);

/// The line pressed at `y` with the tree `height` tall.
#[derive(Clone, Copy, Debug)]
struct Press {
    y: Pixels,
    height: Pixels,
}

/// What the line keeps between frames.
#[derive(Default)]
pub(super) struct TreeSplit {
    /// The tree's share while the line is dragged, until it is let go.
    dragged: Option<f32>,
    pressed: Option<Press>,
    laid_out: Rc<Cell<Option<LaidOut>>>,
}

/// The tree and the room under the header, as last laid out.
#[derive(Clone, Copy, Debug)]
struct LaidOut {
    tree: Bounds<Pixels>,
    room: Bounds<Pixels>,
}

/// The tree's height in design pixels with `rows` rows, and the line of
/// hidden test files if `hidden`: what it needs to show them all.
pub(super) fn content_height(rows: usize, hidden: bool) -> f32 {
    ROW * rows as f32 + PAD * 2. + if hidden { HIDDEN_LINE } else { 0. }
}

/// The least height of a tree with more rows than [`LEAST_ROWS`], in
/// design pixels.
pub(super) fn least_height() -> f32 {
    ROW * LEAST_ROWS + PAD * 2.
}

/// The tree `height` tall kept to its least and its rows' `content`,
/// both in design pixels, in a room `room` tall, at `rem`: the diff
/// keeps its least first, then the tree its own.
fn clamp_height(height: Pixels, content: f32, room: Pixels, rem: Pixels) -> Pixels {
    let content = style::r(content).to_pixels(rem) + style::border::HAIRLINE;
    let least = style::r(least_height()).to_pixels(rem).min(content);
    let most = content.min(room - style::r(LEAST_DIFF).to_pixels(rem));
    height.min(most).max(least)
}

impl ChangesView {
    /// The tree's share of the room under the header: the dragged one,
    /// or the one kept; `None` for the automatic height.
    pub(super) fn tree_share(&self, cx: &App) -> Option<f32> {
        (self.tree_split.dragged).or_else(|| cx.try_global::<TreeShare>()?.get())
    }

    /// The tree shows its rows, with the line under it.
    fn tree_rows_show(&self) -> bool {
        self.tree_open
            && matches!(&self.listing, Listing::Ready(c) if c.unavailable.is_none() && !c.files.is_empty())
    }

    /// The tree over `diff`, the line between them.
    pub(super) fn tree_and_diff(
        &self,
        tree: AnyElement,
        diff: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let laid_out = self.tree_split.laid_out.clone();
        let view = cx.entity_id();
        let line = self.tree_rows_show().then(|| self.tree_line(cx));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_children_prepainted(move |children, _, _| {
                if let [tree, diff] = children[..] {
                    laid_out.set(Some(LaidOut {
                        tree,
                        room: tree.union(&diff),
                    }));
                }
            })
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<LineDrag>, window, cx| {
                    if *event.drag(cx) == LineDrag(view) {
                        let room = event.bounds.size.height;
                        this.move_tree_line(event.event.position.y, room, window.rem_size(), cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.release_tree_line(event.position.y, window.rem_size(), cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.release_tree_line(event.position.y, window.rem_size(), cx)
                }),
            )
            .child(tree)
            // The line's grab area is the diff's last child, so it lies
            // over both the diff and the tree.
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(diff)
                    .children(line),
            )
            .into_any_element()
    }

    /// The grab area over the tree's bottom border, at the diff's top.
    fn tree_line(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let dragging = self.tree_split.dragged.is_some();
        let group = SharedString::from(format!("changes-tree-line-{}", cx.entity_id()));
        div()
            .id("changes-tree-line")
            .group(group.clone())
            .debug_selector(|| "changes-tree-line".into())
            .absolute()
            .occlude()
            .left_0()
            .right_0()
            .top(px(-(GRAB + 1.) / 2.))
            .h(px(GRAB))
            .flex()
            .flex_col()
            .justify_center()
            .cursor(CursorStyle::ResizeUpDown)
            .child(div().h(px(1.)).w_full().map(|line| match dragging {
                true => line.bg(style::stripe()),
                false => line.group_hover(group, |s| s.bg(style::stripe())),
            }))
            .children(crate::dev_control::maybe_target(|| "changes-tree-line"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.press_tree_line(event.position.y, event.click_count, cx);
                }),
            )
            .on_drag(LineDrag(cx.entity_id()), |_, _, _, cx| {
                cx.new(|_| EmptyView)
            })
    }

    fn press_tree_line(&mut self, y: Pixels, clicks: usize, cx: &mut Context<Self>) {
        let split = &mut self.tree_split;
        split.pressed = None;
        split.dragged = None;
        if clicks == 2 {
            cx.set_global(TreeShare(None));
        } else if let Some(laid_out) = split.laid_out.get() {
            split.pressed = Some(Press {
                y,
                height: laid_out.tree.size.height,
            });
        }
        cx.notify();
    }

    /// Follows a drag of the line to `y`, in a room `room` tall under the
    /// header.
    fn move_tree_line(&mut self, y: Pixels, room: Pixels, rem: Pixels, cx: &mut Context<Self>) {
        let Some(press) = self.tree_split.pressed else {
            return;
        };
        if room <= px(0.) {
            return;
        }
        let content = content_height(self.tree_shown.len(), self.hide_tests);
        let height = clamp_height(press.height + (y - press.y), content, room, rem);
        let share = Some(height / room);
        if self.tree_split.dragged != share {
            self.tree_split.dragged = share;
            cx.notify();
        }
    }

    /// Lets go of the line at `y`, keeping the share it was dragged to.
    /// GPUI starts a drag in the move that crosses its threshold and
    /// reports moves only after it, so a quick drag has its share set
    /// here.
    fn release_tree_line(&mut self, y: Pixels, rem: Pixels, cx: &mut Context<Self>) {
        if self.tree_split.pressed.is_none() {
            return;
        }
        if cx.has_active_drag()
            && let Some(laid_out) = self.tree_split.laid_out.get()
        {
            self.move_tree_line(y, laid_out.room.size.height, rem, cx);
        }
        self.tree_split.pressed = None;
        if let Some(share) = self.tree_split.dragged.take() {
            cx.set_global(TreeShare::of(share));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_share_is_read_and_stored_beside_the_rest() {
        let blob = TreeShare(Some(420)).patch(Some(r#"{"text_size_offset":1}"#));
        let blob = blob.expect("an object");
        assert_eq!(TreeShare::parse(Some(&blob)), TreeShare(Some(420)));
        assert!(blob.contains("text_size_offset"));
        let reset = TreeShare(None).patch(Some(&blob)).unwrap();
        assert_eq!(reset, r#"{"text_size_offset":1}"#);
        assert_eq!(
            TreeShare::parse(Some(r#"{"changes_tree_share":5000}"#)),
            TreeShare(None)
        );
        assert_eq!(TreeShare(None).patch(Some("[]")), None);
    }

    #[test]
    fn the_tree_keeps_a_few_rows_and_the_diff_a_few_lines() {
        let rem = px(16.);
        let design = |d: f32| style::r(d).to_pixels(rem);
        let room = design(800.);
        let content = content_height(100, false);
        // Mid-room, the height is the one dragged to.
        assert_eq!(clamp_height(design(300.), content, room, rem), design(300.));
        // Up past its least, the tree keeps three rows.
        let least = design(least_height());
        assert_eq!(clamp_height(px(0.), content, room, rem), least);
        // Down past the diff's least, the diff keeps its own.
        let most = room - design(LEAST_DIFF);
        assert_eq!(clamp_height(room, content, room, rem), most);
        // A short tree is never taller than its rows.
        let few = content_height(4, false);
        let rows = design(few) + style::border::HAIRLINE;
        assert_eq!(clamp_height(room, few, room, rem), rows);
        // Nor held taller than them by its least.
        let one = content_height(1, false);
        let row = design(one) + style::border::HAIRLINE;
        assert_eq!(clamp_height(px(0.), one, room, rem), row);
    }
}
