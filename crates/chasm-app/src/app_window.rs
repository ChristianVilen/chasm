//! The shell's window over the app's lifetime. On macOS the app keeps
//! running when its last window closes, as a Mac app does, so banners,
//! sounds and the Dock's count go on; clicking the Dock icon or a banner
//! opens a new window. On Linux it does so while `ui.keep_running` is on
//! (`crate::background`), and a tray icon, a banner or another launch opens
//! the window. Otherwise closing the last window quits the app.

use std::rc::Rc;

use anyhow::Result;
use gpui::{App, Global, KeyContext, QuitMode, Window, WindowHandle, WindowId};

use crate::actions::Actions;
use crate::notifications::Notifier;
use crate::shell::{Quit, Root};

/// Whether the app outlives its last window.
pub fn keeps_running(cx: &App) -> bool {
    #[cfg(target_os = "linux")]
    return crate::background::on(cx) && crate::instance::reachable();
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        cfg!(target_os = "macos")
    }
}

/// Whether an app started on `channel` may do without a window: what
/// [`keeps_running`] says once it runs.
pub fn may_start_windowless(channel: &chasm_core::channel::Channel) -> bool {
    #[cfg(target_os = "linux")]
    return crate::background::configured(channel) && crate::instance::reachable();
    #[cfg(not(target_os = "linux"))]
    {
        let _ = channel;
        cfg!(target_os = "macos")
    }
}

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
    // `closed` decides instead of GPUI, which quits with the last window
    // everywhere but on macOS.
    cx.set_quit_mode(QuitMode::Explicit);
    cx.on_window_closed(closed).detach();
    // The menu bar's Quit with no window to handle it.
    cx.on_action(|_: &Quit, cx| cx.quit());
}

fn closed(cx: &mut App, id: WindowId) {
    Notifier::window_closed(id, cx);
    let quitting = std::mem::take(&mut cx.global_mut::<Quitting>().0);
    if cx.windows().is_empty() && (quitting || !keeps_running(cx)) {
        crate::dev_control::quit(cx);
    }
}

/// Quit from the window: its drafts are saved as closing it saves them,
/// then the app quits.
pub fn quit(window: &mut Window, cx: &mut App) {
    cx.global_mut::<Quitting>().0 = true;
    Actions::close_window(window, cx);
}

/// Quit from outside the window, as from the tray: as [`quit`] if one is
/// open.
#[cfg(target_os = "linux")]
pub fn quit_from_outside(cx: &mut App) {
    match current(cx) {
        Some(window) => {
            let _ = window.update(cx, |_, window, cx| quit(window, cx));
        }
        None => crate::dev_control::quit(cx),
    }
}

/// Quits if no window is open, once nothing keeps the app without one.
#[cfg(target_os = "linux")]
pub fn quit_unless_open(cx: &mut App) {
    if cx.windows().is_empty() {
        crate::dev_control::quit(cx);
    }
}

/// The window stays open over unsaved drafts, and says so: a Quit from the
/// tray brings it forward, as it may be behind others.
pub fn held(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if cx.try_global::<Quitting>().is_some_and(|q| q.0) && crate::background::on(cx) {
        crate::notifications::Notifier::bring_forward(None, cx);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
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
        .inspect_err(|err| {
            eprintln!("chasm-app: couldn't open the window: {err:#}");
            // Nothing else could show it either; the next launch starts
            // afresh instead of asking this app in vain.
            #[cfg(target_os = "linux")]
            quit_unless_open(cx);
        })
        .ok()
}
