//! The channel's one app: a second launch, or `chasm open`, shows this
//! app's window instead of starting another app
//! ([`chasm_core::app_instance`]).

use std::sync::Mutex;

use chasm_core::app_instance::Listener;
use chasm_core::channel::ChannelPaths;
use gpui::App;

use crate::app_window;

static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

/// Starts taking requests to show the window. Without the socket the app
/// still runs; only a second launch can't reach it.
pub fn listen(paths: &ChannelPaths, cx: &mut App) {
    let (shown, requests) = async_channel::unbounded::<()>();
    let listener = Listener::bind(paths, move || {
        let _ = shown.send_blocking(());
    });
    match listener {
        Ok(listener) => *LISTENER.lock().unwrap() = Some(listener),
        Err(err) => {
            eprintln!("chasm-app: no single-instance socket: {err}");
            return;
        }
    }
    cx.spawn(async move |cx| {
        while requests.recv().await.is_ok() {
            cx.update(show);
        }
    })
    .detach();
}

/// Lets the app started to replace this one take the socket.
pub fn release() {
    if let Some(listener) = LISTENER.lock().unwrap().take() {
        listener.release();
    }
}

/// Shows the window, opening one if none is open, and brings the app to
/// the front; a controlled app stays where it is.
fn show(cx: &mut App) {
    let Some(window) = app_window::show(cx) else {
        return;
    };
    if crate::dev_control::enabled() {
        return;
    }
    cx.activate(true);
    let _ = window.update(cx, |_, window, _| window.activate_window());
}
