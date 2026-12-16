//! The empty space of the top rows moves and zooms the window. Linux
//! requests server decorations (GPUI's default), but a Wayland compositor
//! can leave the buttons and resize handles to the client.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    ClickEvent, Div, ElementId, MouseButton, MouseMoveEvent, Pixels, Stateful, Window, div,
    prelude::*, px,
};

/// The sidebar's top row, which holds any in-window controls.
pub const ROW_HEIGHT: f32 = 44.;
const BUTTON: Pixels = px(26.);

/// Where the native close button's frame goes, from the window's top left:
/// AppKit's 14pt frames, centred in the top row, with the close circle at
/// the prototype's 13pt from the left edge.
#[cfg(target_os = "macos")]
pub fn traffic_light_position() -> gpui::Point<Pixels> {
    gpui::point(px(13.), px((ROW_HEIGHT - 14.) / 2.))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Controls {
    #[default]
    None,
    TrafficLights,
    Client {
        buttons: gpui::WindowControls,
        maximized: bool,
    },
}

impl Controls {
    pub fn for_window(window: &Window) -> Self {
        if window.is_fullscreen() || window.is_simple_fullscreen() {
            return Self::None;
        }
        if cfg!(target_os = "macos") {
            return Self::TrafficLights;
        }
        if matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        ) {
            return Self::Client {
                buttons: window.window_controls(),
                maximized: window.is_maximized(),
            };
        }
        Self::None
    }

    pub fn inset(self) -> Pixels {
        match self {
            Self::None => px(13.),
            // AppKit's three buttons end at 73pt, then 16pt to the profile.
            Self::TrafficLights => px(89.),
            Self::Client { buttons, .. } => {
                px(16.)
                    + BUTTON * (1 + u8::from(buttons.minimize) + u8::from(buttons.maximize)) as f32
            }
        }
    }

    pub fn render(self, close: fn(&mut Window, &mut gpui::App)) -> Option<Div> {
        use crate::{
            icons::{Icon, icon},
            style, tooltip,
        };
        let Self::Client { buttons, maximized } = self else {
            return None;
        };
        let button = |label: &'static str, glyph| {
            div()
                .id(label)
                .debug_selector(move || label.to_owned())
                .size(BUTTON)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R6)
                .hover(|s| s.bg(style::hover()))
                .active(|s| s.bg(style::press()))
                .tooltip(move |_, cx| tooltip::text(label, cx))
                .child(icon(glyph, style::icon::I14).text_color(style::text()))
        };
        Some(
            div()
                .absolute()
                .occlude()
                .left(px(8.))
                .h_full()
                .flex()
                .items_center()
                .child(button("Close", Icon::X).on_click(move |_, window, cx| close(window, cx)))
                .when(buttons.minimize, |row| {
                    row.child(
                        button("Minimize", Icon::Minus)
                            .on_click(|_, window, _| window.minimize_window()),
                    )
                })
                .when(buttons.maximize, |row| {
                    row.child(
                        if maximized {
                            button("Restore", Icon::Restore)
                        } else {
                            button("Maximize", Icon::Maximise)
                        }
                        .on_click(|_, window, _| window.zoom_window()),
                    )
                }),
        )
    }
}

/// The button that hides the sidebar, or shows it again: the first thing
/// after the window's controls, at the same place whether the sidebar
/// shows or not.
pub fn sidebar_button(
    hidden: bool,
    on_click: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    use crate::{
        icons::{Icon, icon},
        prefix::Cmd,
        style,
    };
    use chasm_ui::tip::Beside as _;
    let tip = if hidden {
        "Show sidebar"
    } else {
        "Hide sidebar"
    };
    div()
        .id("sidebar-toggle")
        .debug_selector(|| "sidebar-toggle".to_owned())
        .group("sidebar-toggle")
        .relative()
        .flex_none()
        .size(style::r(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .active(|s| s.bg(style::press()))
        .tooltip_beside(move |_, cx| crate::tooltip::command(tip, Cmd::ToggleSidebar, cx))
        // A press here isn't the start of a move of the window.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_: &ClickEvent, window, cx| on_click(window, cx))
        .children(crate::dev_control::maybe_target(|| "sidebar-toggle"))
        .child(
            icon(Icon::Sidebar, style::icon::I14)
                .text_color(style::faint())
                .group_hover("sidebar-toggle", |s| s.text_color(style::text())),
        )
}

pub fn resize_handles(window: &Window) -> Vec<Div> {
    use gpui::{CursorStyle::*, Decorations, ResizeEdge::*};
    let Decorations::Client { tiling } = window.window_decorations() else {
        return vec![];
    };
    if window.is_fullscreen() || window.is_maximized() {
        return vec![];
    }
    let grip = px(4.);
    let handle = |edge, cursor| {
        div()
            .absolute()
            .occlude()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                window.start_window_resize(edge)
            })
    };
    let mut handles = Vec::new();
    if !tiling.left {
        handles.push(handle(Left, ResizeLeftRight).left_0().h_full().w(grip));
    }
    if !tiling.right {
        handles.push(handle(Right, ResizeLeftRight).right_0().h_full().w(grip));
    }
    if !tiling.top {
        handles.push(handle(Top, ResizeUpDown).top_0().w_full().h(grip));
        if !tiling.left {
            handles.push(
                handle(TopLeft, ResizeUpLeftDownRight)
                    .top_0()
                    .left_0()
                    .size(grip * 2.),
            );
        }
        if !tiling.right {
            handles.push(
                handle(TopRight, ResizeUpRightDownLeft)
                    .top_0()
                    .right_0()
                    .size(grip * 2.),
            );
        }
    }
    if !tiling.bottom {
        handles.push(handle(Bottom, ResizeUpDown).bottom_0().w_full().h(grip));
        if !tiling.left {
            handles.push(
                handle(BottomLeft, ResizeUpRightDownLeft)
                    .bottom_0()
                    .left_0()
                    .size(grip * 2.),
            );
        }
        if !tiling.right {
            handles.push(
                handle(BottomRight, ResizeUpLeftDownRight)
                    .bottom_0()
                    .right_0()
                    .size(grip * 2.),
            );
        }
    }
    handles
}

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
                    #[cfg(target_os = "linux")]
                    if window.window_controls().maximize && !window.is_fullscreen() {
                        window.zoom_window();
                    }
                    #[cfg(not(target_os = "linux"))]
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Row(Controls);

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .flex()
                .h(px(ROW_HEIGHT))
                .children(self.0.render(|window, _| window.remove_window()))
        }
    }

    #[gpui::test]
    fn client_buttons_fit_before_the_profile_and_follow_compositor_capabilities(
        cx: &mut gpui::TestAppContext,
    ) {
        let controls = Controls::Client {
            buttons: gpui::WindowControls {
                minimize: false,
                ..Default::default()
            },
            maximized: true,
        };
        let (_, cx) = cx.add_window_view(|_, _| Row(controls));
        cx.run_until_parked();
        let close = cx.debug_bounds("Close").unwrap();
        let restore = cx.debug_bounds("Restore").unwrap();
        assert_eq!(close.right(), restore.left());
        assert!(restore.right() < controls.inset());
        assert!(cx.debug_bounds("Minimize").is_none());
        assert!(cx.debug_bounds("Maximize").is_none());
        assert_eq!(Controls::None.inset(), px(13.));
        assert_eq!(Controls::TrafficLights.inset(), px(89.));
    }
}
