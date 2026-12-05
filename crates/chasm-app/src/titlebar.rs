//! The window has no title bar of its own: the content runs to the top
//! edge, the native traffic lights sit in the sidebar's top row, and the
//! empty space of the top rows moves and zooms the window as a title bar
//! does.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    ClickEvent, Div, ElementId, MouseButton, MouseMoveEvent, Pixels, Point, Stateful, div, point,
    prelude::*, px,
};

/// The sidebar's top row, which holds the traffic lights.
pub const ROW_HEIGHT: f32 = 44.;

/// Where the native close button's frame goes, from the window's top left:
/// AppKit's 14pt frames, centred in the top row, with the close circle at
/// the prototype's 13pt from the left edge.
pub fn traffic_light_position() -> Point<Pixels> {
    point(px(13.), px((ROW_HEIGHT - 14.) / 2.))
}

/// How far the top row's content starts from the left edge to clear the
/// traffic lights: AppKit's three buttons from 13pt end at 73pt, then the
/// prototype's 16pt between the lights and the profile.
pub const LIGHTS_INSET: f32 = 89.;

/// The left padding of a top row with nothing to clear, as in full screen,
/// where macOS hides the lights.
pub const PLAIN_INSET: f32 = 13.;

/// A press on a drag area that hasn't moved yet. It lives with the window
/// rather than an element, so a frame drawn between the press and the
/// first move doesn't forget it.
#[derive(Clone, Default)]
pub struct Drag(Rc<Cell<bool>>);

impl Drag {
    /// An empty stretch of a top row: dragging it moves the window, and a
    /// double click does what the user's setting for a title bar says
    /// (zoom, by default). Its children get the gestures too, so it should
    /// hold only text, not buttons.
    pub fn area(&self, id: impl Into<ElementId>) -> Stateful<Div> {
        let armed = self.0.clone();
        div()
            .id(id)
            // The second press of a double click doesn't move the window,
            // however the pointer jitters before its release.
            .on_mouse_down(MouseButton::Left, move |event, _, _| {
                armed.set(event.click_count == 1)
            })
            .on_click(|event: &ClickEvent, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            })
    }

    /// Starts the move on the window's root, which sees the first move
    /// wherever it lands, and every release.
    pub fn follow(&self, root: Div) -> Div {
        let (moved, released) = (self.0.clone(), self.0.clone());
        root.on_mouse_move(move |event: &MouseMoveEvent, window, _| {
            if moved.replace(false) && event.pressed_button == Some(MouseButton::Left) {
                window.start_window_move();
            }
        })
        .capture_any_mouse_up(move |_, _, _| released.set(false))
    }
}
