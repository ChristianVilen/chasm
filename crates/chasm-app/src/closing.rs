//! What the window does around closing that only its views can: what is
//! typed in them that chasmd isn't told of. The app installs it.

use std::io;

use gpui::{App, Global, Window};

#[derive(Clone, Copy)]
pub struct WindowHooks {
    /// Keeps on disk, for the next process, what is typed in the window.
    pub save_closing: fn(&Window, &mut App) -> io::Result<()>,
    /// Leaves what is typed in the window, which closes, for the next one.
    pub leave_typed: fn(&Window, &mut App),
    /// The window stays open over unsaved drafts, and says so.
    pub held: fn(&mut App),
}

impl Global for WindowHooks {}

fn hooks(cx: &App) -> Option<WindowHooks> {
    cx.try_global().copied()
}

pub fn save_closing(window: &Window, cx: &mut App) -> io::Result<()> {
    match hooks(cx) {
        Some(hooks) => (hooks.save_closing)(window, cx),
        None => Err(io::ErrorKind::Unsupported.into()),
    }
}

pub fn leave_typed(window: &Window, cx: &mut App) {
    if let Some(hooks) = hooks(cx) {
        (hooks.leave_typed)(window, cx);
    }
}

pub fn held(cx: &mut App) {
    if let Some(hooks) = hooks(cx) {
        (hooks.held)(cx);
    }
}
