//! The shell's window over the app's lifetime. On macOS the app keeps
//! running when its last window closes, as a Mac app does, so banners,
//! sounds and the Dock's count go on; clicking the Dock icon or a banner
//! opens a new window. Elsewhere closing the last window quits the app.

use std::rc::Rc;

use anyhow::Result;
use gpui::{App, Global, KeyContext, Window, WindowHandle, WindowId};

use crate::actions::Actions;
use crate::notifications::Notifier;
use crate::shell::{Quit, Root};

/// Whether the app outlives its last window.
pub const KEEPS_RUNNING: bool = cfg!(target_os = "macos");

type Open = Rc<dyn Fn(&mut App) -> Result<WindowHandle<Root>>>;

/// Opens a new shell window.
struct Opener(Open);

impl Global for Opener {}

/// Quit was chosen while a window was open: the app quits once the
/// window has saved its drafts and closed.
#[derive(Default)]
struct Quitting(bool);

impl Global for Quitting {}

/// Keeps `open` for opening the shell's window again, and decides what
/// closing a window does.
pub fn init(open: impl Fn(&mut App) -> Result<WindowHandle<Root>> + 'static, cx: &mut App) {
    cx.set_global(Opener(Rc::new(open)));
    cx.set_global(Quitting::default());
    cx.on_window_closed(closed).detach();
    // The menu bar's Quit with no window to handle it.
    cx.on_action(|_: &Quit, cx| cx.quit());
}

fn closed(cx: &mut App, id: WindowId) {
    Notifier::window_closed(id, cx);
    let quitting = std::mem::take(&mut cx.global_mut::<Quitting>().0);
    if cx.windows().is_empty() && (quitting || !KEEPS_RUNNING) {
        cx.quit();
    }
}

/// Quit from the window: its drafts are saved as closing it saves them,
/// then the app quits.
pub fn quit(window: &mut Window, cx: &mut App) {
    cx.global_mut::<Quitting>().0 = true;
    Actions::close_window(window, cx);
}

/// The shell's window, if one is open.
pub fn current(cx: &App) -> Option<WindowHandle<Root>> {
    cx.windows()
        .into_iter()
        .find_map(|window| window.downcast::<Root>())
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

/// The shell's window, opening one if none is open.
pub fn show(cx: &mut App) -> Option<WindowHandle<Root>> {
    if let Some(window) = current(cx) {
        return Some(window);
    }
    let open = cx.try_global::<Opener>()?.0.clone();
    open(cx)
        .inspect_err(|err| eprintln!("chasm-app: couldn't open the window: {err:#}"))
        .ok()
}
