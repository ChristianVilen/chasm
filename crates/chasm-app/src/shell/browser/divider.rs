//! The divider between a chat and what is [`Beside`] it, its browser or a
//! device: dragged to share the split between them, double-clicked back to
//! [`Beside::share`]. Each chat's share lasts while the app runs; the
//! devices' one is kept in the `display` blob.
//!
//! A native page draws over GPUI wherever it lies, so the divider's grab
//! area lies over the chat and the edge of what is beside it, never a page:
//! a press there is GPUI's, and AppKit keeps the drag's moves and its
//! release with the view that took the press, whatever they cross.

use super::*;
use crate::display_blob;
use gpui::{CursorStyle, DragMoveEvent, EmptyView, MouseUpEvent};

/// The browser's share of the split until its divider is dragged, and
/// after a double click on it.
pub(super) const SHARE: f32 = 0.45;
/// A device's: most are tall and narrow.
const DEVICE_SHARE: f32 = 0.36;
/// The divider's grab area across, in pixels: the border of what is
/// beside the chat, and the chat next to it.
const GRAB: f32 = 9.;
/// The least room either side keeps, in design pixels (wide, high): the
/// browser's toolbar and a note on the page, the chat's header and
/// composer, its task list and a line or two of the conversation.
const MIN_BROWSER: (f32, f32) = (280., 260.);
const MIN_CHAT: (f32, f32) = (240., 320.);
/// A device pane's: its toolbar, and a screen that can still be used.
const MIN_DEVICE: (f32, f32) = (252., 260.);

/// What shares the split with a chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::shell) enum Beside {
    /// This chat's browser.
    Browser(SessionId),
    /// The device of the chat's worktree.
    Device,
}

impl Beside {
    fn share(self) -> f32 {
        match self {
            Beside::Browser(_) => SHARE,
            Beside::Device => DEVICE_SHARE,
        }
    }

    fn least(self) -> (f32, f32) {
        match self {
            Beside::Browser(_) => MIN_BROWSER,
            Beside::Device => MIN_DEVICE,
        }
    }
}

/// A drag of the divider of `owner`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DividerDrag {
    owner: Beside,
    direction: Direction,
    /// From the edge of what is beside the chat to where the divider was
    /// pressed, along
    /// the split, so the divider doesn't jump to the pointer.
    offset: Pixels,
    /// The window's rem then, which the least room is in.
    rem: Pixels,
}

/// The key of the `display` blob the devices' share is kept under.
const DEVICE_KEY: &str = "device_panel_share";

/// The split's shares and the divider's drag.
#[derive(Default)]
pub(in crate::shell) struct Divider {
    /// Each chat's share, and whether the split it was dragged in is
    /// side by side: one across isn't one down.
    pub(super) shares: HashMap<Beside, (bool, f32)>,
    pressed: Option<DividerDrag>,
    pub(super) laid_out: Rc<Cell<Option<LaidOut>>>,
}

impl Divider {
    /// How wide `owner` is at the side of a chat in a split `length` wide.
    pub(in crate::shell) fn width(&self, owner: Beside, length: Pixels, rem: Pixels) -> Pixels {
        let share = match self.shares.get(&owner) {
            Some(&(true, share)) => share,
            _ => owner.share(),
        };
        let (browser, chat) = least(owner, Direction::Right, length, rem);
        (length * share).min(length - chat).max(browser)
    }

    /// Takes the devices' share as the `display` blob has it.
    pub(in crate::shell) fn read_device_share(&mut self, blob: Option<&str>) {
        match display_blob::share(blob, DEVICE_KEY) {
            // A device is always at the chat's side.
            Some(share) => (self.shares).insert(Beside::Device, (true, f32::from(share) / 1000.)),
            None => self.shares.remove(&Beside::Device),
        };
    }

    pub(in crate::shell) fn patch_device_share(&self, blob: Option<&str>) -> Option<String> {
        let share = self.shares.get(&Beside::Device);
        let share = share.map(|(_, share)| display_blob::thousandths(*share).into());
        display_blob::with_number(blob, DEVICE_KEY, share)
    }
}

/// Where a chat's split and what is beside it were laid out last.
#[derive(Clone, Copy, Debug)]
pub(super) struct LaidOut {
    owner: Beside,
    direction: Direction,
    pub(super) split: Rect,
    pub(super) browser: Rect,
    rem: Pixels,
}

fn horizontal(direction: Direction) -> bool {
    matches!(direction, Direction::Left | Direction::Right)
}

/// Where what is beside the chat meets it, along the split.
fn edge(direction: Direction, browser: Rect) -> Pixels {
    match direction {
        Direction::Right => browser.left(),
        Direction::Left => browser.right(),
        Direction::Down => browser.top(),
        Direction::Up => browser.bottom(),
    }
}

fn along(direction: Direction, at: Point<Pixels>) -> Pixels {
    if horizontal(direction) { at.x } else { at.y }
}

/// The split's length, along it.
fn length(direction: Direction, split: Rect) -> Pixels {
    match horizontal(direction) {
        true => split.size.width,
        false => split.size.height,
    }
}

/// The least room `owner` and the chat keep in a split `length` long:
/// `owner` its own first, when there is room for only one.
fn least(owner: Beside, direction: Direction, length: Pixels, rem: Pixels) -> (Pixels, Pixels) {
    let pick =
        |(w, h): (f32, f32)| style::r(if horizontal(direction) { w } else { h }).to_pixels(rem);
    let browser = pick(owner.least()).min(length);
    (browser, pick(MIN_CHAT).min(length - browser))
}

/// `owner`'s share of `split` with its edge at `at`, kept to what
/// leaves both sides their least room.
fn share_at(owner: Beside, direction: Direction, split: Rect, at: Pixels, rem: Pixels) -> f32 {
    let length = length(direction, split);
    let extent = match direction {
        Direction::Right => split.right() - at,
        Direction::Left => at - split.left(),
        Direction::Down => split.bottom() - at,
        Direction::Up => at - split.top(),
    };
    if length <= px(0.) {
        return owner.share();
    }
    let (browser, chat) = least(owner, direction, length, rem);
    extent.min(length - chat).max(browser) / length
}

impl Shell {
    /// `chat` and `browser`, which holds `owner`, sharing the split as
    /// `owner`'s divider has it, the divider between them.
    pub(in crate::shell) fn browser_layout(
        &self,
        owner: Beside,
        direction: Direction,
        chat: Div,
        browser: Div,
        cx: &Context<Self>,
    ) -> Div {
        let divider = &self.browser_divider;
        let share = match divider.shares.get(&owner) {
            Some(&(across, share)) if across == horizontal(direction) => share,
            _ => owner.share(),
        };
        let dragging = divider.pressed.is_some_and(|d| d.owner == owner);
        let laid_out = divider.laid_out.clone();
        // The least room of the split as it was last laid out: one that
        // changed size is laid out again to its own.
        let room = laid_out
            .get()
            .map(|l| least(owner, direction, length(direction, l.split), l.rem));
        let grab = self.grab(owner, direction, dragging, cx);
        // The split's own bounds, which its sides may overflow.
        let whole = gpui::canvas(|_, _, _| {}, |_, _, _, _| {})
            .absolute()
            .size_full();
        split_layout(direction, share, room, chat, browser.relative().child(grab))
            .child(whole)
            .on_children_prepainted(move |children, window, _| {
                let [_, browser, split] = children[..] else {
                    return;
                };
                let now = LaidOut {
                    owner,
                    direction,
                    split,
                    browser,
                    rem: window.rem_size(),
                };
                let before = laid_out.replace(Some(now));
                if before.is_none_or(|b| {
                    length(direction, b.split) != length(direction, now.split) || b.rem != now.rem
                }) {
                    window.request_animation_frame();
                }
            })
            .on_drag_move(
                cx.listener(move |shell, event: &DragMoveEvent<DividerDrag>, _, cx| {
                    let drag = *event.drag(cx);
                    if drag.owner == owner && drag.direction == direction {
                        shell.move_divider(drag.owner, event.bounds, event.event.position, cx);
                    }
                }),
            )
    }

    /// The divider's grab area, a child of `owner` at its edge, out
    /// over the chat: drawn after the chat, so it is on top.
    fn grab(
        &self,
        owner: Beside,
        direction: Direction,
        dragging: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        // Out from inside `owner`'s border, which it covers too.
        let out = px(-GRAB);
        let id = SharedString::from(match owner {
            Beside::Browser(id) => format!("browser-divider-{id}"),
            Beside::Device => "device-divider".to_owned(),
        });
        let line = div()
            .flex_none()
            .map(|line| match horizontal(direction) {
                true => line.w(px(1.)).h_full(),
                false => line.h(px(1.)).w_full(),
            })
            .map(|line| match dragging {
                true => line.bg(style::stripe()),
                false => line.group_hover(id.clone(), |s| s.bg(style::stripe())),
            });
        div()
            .id(id.clone())
            .group(id.clone())
            .debug_selector(|| "browser-divider".into())
            .absolute()
            .occlude()
            .flex()
            .map(|grab| match direction {
                Direction::Right => grab.top_0().bottom_0().left(out).w(px(GRAB)).justify_end(),
                Direction::Left => grab.top_0().bottom_0().right(out).w(px(GRAB)),
                Direction::Down => {
                    let grab = grab.left_0().right_0().top(out).h(px(GRAB));
                    grab.flex_col().justify_end()
                }
                Direction::Up => grab.left_0().right_0().bottom(out).h(px(GRAB)).flex_col(),
            })
            .cursor(match horizontal(direction) {
                true => CursorStyle::ResizeLeftRight,
                false => CursorStyle::ResizeUpDown,
            })
            .child(line)
            .children(crate::dev_control::maybe_target(|| "browser-divider"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    shell.press_divider(owner, direction, event, window, cx)
                }),
            )
            .on_drag(
                DividerDrag {
                    owner,
                    direction,
                    offset: px(0.),
                    rem: px(0.),
                },
                |_, _, _, cx| cx.new(|_| EmptyView),
            )
    }

    /// Ends a drag of the divider where it is, as its split goes.
    pub(super) fn drop_browser_divider(&mut self) {
        self.browser_divider.pressed = None;
    }

    fn press_divider(
        &mut self,
        owner: Beside,
        direction: Direction,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A capture under way is of the page at its old size.
        if let Beside::Browser(id) = owner
            && let Some(browser) = self.browsers.get(&id)
        {
            browser.update(cx, |b, cx| b.cancel_capture(window, cx));
        }
        let divider = &mut self.browser_divider;
        divider.pressed = None;
        if event.click_count == 2 {
            divider.shares.remove(&owner);
            if owner == Beside::Device {
                self.display_dirty = true;
                self.save_display_state(cx);
            }
        } else if let Some(laid_out) = divider.laid_out.get().filter(|l| l.owner == owner) {
            divider.pressed = Some(DividerDrag {
                owner,
                direction,
                offset: along(direction, event.position) - edge(direction, laid_out.browser),
                rem: laid_out.rem,
            });
        }
        cx.notify();
    }

    /// Follows a drag of `owner`'s divider to `at`, in `split`. The
    /// drag's own value is the one it started with; the press holds where
    /// it was pressed.
    fn move_divider(
        &mut self,
        owner: Beside,
        split: Rect,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(pressed) = self.browser_divider.pressed.filter(|p| p.owner == owner) else {
            return;
        };
        let edge = along(pressed.direction, at) - pressed.offset;
        let share = share_at(owner, pressed.direction, split, edge, pressed.rem);
        let share = (horizontal(pressed.direction), share);
        if self.browser_divider.shares.insert(owner, share) != Some(share) {
            cx.notify();
        }
    }

    /// Lets go of the divider. GPUI starts a drag in the move that
    /// crosses its threshold and reports moves only after it, so a quick
    /// drag has its share set here, if its split still shows.
    pub(in crate::shell) fn release_browser_divider(
        &mut self,
        event: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) {
        let divider = &self.browser_divider;
        let Some(pressed) = divider
            .pressed
            .filter(|_| event.button == MouseButton::Left)
        else {
            return;
        };
        let shown = divider.laid_out.get().filter(|l| {
            (l.owner, l.direction) == (pressed.owner, pressed.direction)
                && self.shown_beside(cx) == Some(pressed.owner)
        });
        if let Some(laid_out) = shown.filter(|_| cx.has_active_drag()) {
            self.move_divider(pressed.owner, laid_out.split, event.position, cx);
        }
        if self.browser_divider.pressed.take().map(|p| p.owner) == Some(Beside::Device) {
            self.display_dirty = true;
            self.save_display_state(cx);
        }
        cx.notify();
    }

    /// What shares the split with the chat now.
    pub(super) fn shown_beside(&self, cx: &App) -> Option<Beside> {
        match self.browser_shown_for(cx) {
            Some(id) => Some(Beside::Browser(id)),
            None => self.device_shown(cx).then_some(Beside::Device),
        }
    }

    /// Forgets the shares of chats that are gone.
    pub(super) fn forget_browser_shares(&mut self) {
        let all = &self.all;
        (self.browser_divider.shares).retain(|owner, _| match owner {
            Beside::Browser(id) => all.agent(*id).is_some(),
            Beside::Device => true,
        });
    }
}

/// The chat and, on its `direction` side, `browser`: a browser or a
/// device, taking `share` of the split as room allows, each keeping
/// `least` room if known. `browser` comes second, so what it holds draws
/// over the chat.
pub(super) fn split_layout(
    direction: Direction,
    share: f32,
    least: Option<(Pixels, Pixels)>,
    chat: Div,
    browser: Div,
) -> Div {
    let split = div().flex().flex_1().min_w_0().min_h_0().h_full();
    let browser = browser
        .flex_grow(0.)
        .flex_shrink(1.)
        .flex_basis(relative(share))
        .border_color(style::border());
    let chat = chat.flex_1().min_w_0().min_h_0();
    let (split, browser) = match direction {
        Direction::Right => (split, browser.border_l_1()),
        Direction::Left => (split.flex_row_reverse(), browser.border_r_1()),
        Direction::Down => (split.flex_col(), browser.border_t_1()),
        Direction::Up => (split.flex_col_reverse(), browser.border_b_1()),
    };
    let (browser_least, chat_least) = least.unwrap_or_default();
    match horizontal(direction) {
        true => split
            .child(chat.min_w(chat_least))
            .child(browser.min_w(browser_least)),
        false => split
            .child(chat.min_h(chat_least))
            .child(browser.min_h(browser_least)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn each_side_keeps_its_room_whichever_side_the_browser_is_on() {
        let rem = px(16.);
        let split = Rect::new(point(px(100.), px(50.)), size(px(1000.), px(800.)));
        let least = |(w, h): (f32, f32), direction| {
            let design = if horizontal(direction) { w } else { h };
            style::r(design).to_pixels(rem)
        };
        let browser = Beside::Browser(format!("{:026}", 1).parse().unwrap());
        for (owner, min) in [(browser, MIN_BROWSER), (Beside::Device, MIN_DEVICE)] {
            for (direction, mid, expected, far_in, far_out) in [
                (Direction::Right, px(700.), 0.4, px(90.), px(1200.)),
                (Direction::Left, px(500.), 0.4, px(1200.), px(90.)),
                (Direction::Down, px(450.), 0.5, px(0.), px(900.)),
                (Direction::Up, px(450.), 0.5, px(900.), px(0.)),
            ] {
                let length = match horizontal(direction) {
                    true => px(1000.),
                    false => px(800.),
                };
                let share = |at| share_at(owner, direction, split, at, rem);
                // Edge mid-split: the owner has the far side of it.
                assert!(
                    (share(mid) - expected).abs() < 1e-4,
                    "{owner:?} {direction:?}"
                );
                // Past the chat's far end, the chat keeps its least room.
                let most = 1. - least(MIN_CHAT, direction) / length;
                assert!(
                    (share(far_in) - most).abs() < 1e-4,
                    "{owner:?} {direction:?}"
                );
                // Past the owner's, the owner keeps its own.
                let fewest = least(min, direction) / length;
                assert!(
                    (share(far_out) - fewest).abs() < 1e-4,
                    "{owner:?} {direction:?}"
                );
            }
            // Too small for both, the owner keeps its room.
            let tiny = Rect::new(point(px(0.), px(0.)), size(px(300.), px(300.)));
            let fewest = least(min, Direction::Right) / px(300.);
            let share = share_at(owner, Direction::Right, tiny, px(150.), rem);
            assert!((share - fewest).abs() < 1e-4);
        }
    }
}
