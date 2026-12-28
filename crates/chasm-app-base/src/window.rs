//! What views ask of the window they are in, and what a window asks of the
//! config before chasmd tells it.

use std::rc::Rc;

use gpui::{App, FontWeight, IntoElement, KeyContext, Pixels, SharedString, Styled as _, Window};

use crate::style;

/// The config file as it is now, for `channel`, for what is needed before
/// chasmd tells it. `None` if it doesn't read.
#[cfg(not(target_os = "macos"))]
pub fn configured(channel: &str) -> Option<chasm_config::Config> {
    let home = chasm_core::os::home_dir()?;
    let home = std::path::Path::new(&home);
    let path = chasm_config::path(|name| std::env::var_os(name), home);
    let text = std::fs::read_to_string(path).ok()?;
    chasm_config::parse(&text, channel, home).config
}

/// The key contexts around what has focus in `window`, outermost first.
/// None until the window has drawn its first frame: nothing in it has the
/// keys, and [`Window::context_stack`] panics.
#[expect(clippy::disallowed_methods, reason = "asks only once a frame is drawn")]
pub fn key_contexts(window: &Window, cx: &App) -> Vec<KeyContext> {
    // GPUI lists a window once its first frame is drawn.
    if !cx.windows().contains(&window.window_handle()) {
        return Vec::new();
    }
    window.context_stack()
}

/// An element of no height that keeps where it was last painted in
/// `cell`: the top edge of what follows it, across its parent's width.
pub fn edge(cell: Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>) -> impl IntoElement {
    gpui::canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
        .w_full()
        .h_0()
}

/// The width `text` takes in the window's font at `size` and `weight`,
/// or in `family`.
/// `text`'s width at `size`, in pixels at the design's text size, as the
/// sidebar's widths are written.
pub fn text_width(window: &Window, text: &str, t: style::ty::Type, weight: FontWeight) -> f32 {
    let mut font = window.text_style().font();
    font.weight = weight;
    font.family = t.family();
    font.features = t.features();
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: style::text().into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = (window.text_system()).shape_line(
        SharedString::from(text.to_owned()),
        style::design_px(t.size),
        &[run],
        None,
    );
    f32::from(line.width)
}
