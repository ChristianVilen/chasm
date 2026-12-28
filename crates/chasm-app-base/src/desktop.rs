//! Opening links and showing files in the user's other apps. Dev control
//! notes them instead, as a demo must not launch the user's browser.

use std::path::Path;

use gpui::App;

use crate::control;

/// How Linux opens links and shows files, which reports a failure in the
/// app's window. The app sets it at start.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
pub struct Desktop {
    pub open_url: fn(&str, &App),
    pub reveal: fn(&Path, &App),
}

#[cfg(target_os = "linux")]
impl gpui::Global for Desktop {}

/// Opens `url` in the user's own application, or under dev control only
/// notes it, for `opened` to tell.
pub fn open_url(url: &str, cx: &App) {
    if control::enabled() {
        control::note_opened(url);
    } else {
        #[cfg(any(target_os = "macos", windows))]
        cx.open_url(url);
        #[cfg(target_os = "linux")]
        open_unnoted(url, cx);
    }
}

/// Opens `url` without noting or printing it, also under dev control: for one
/// that holds a secret.
#[cfg(target_os = "linux")]
pub fn open_unnoted(url: &str, cx: &App) {
    match cx.try_global::<Desktop>() {
        Some(desktop) if !cx.is_test() => (desktop.open_url)(url, cx),
        _ => cx.open_url(url),
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Paths [`reveal`] was asked to show on this test's thread.
    pub static REVEALED: std::cell::RefCell<Vec<std::path::PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Shows `path` in the file manager, or under dev control only notes it.
pub fn reveal(path: &Path, cx: &App) {
    if control::enabled() {
        return control::note_revealed(path);
    }
    if cx.is_test() {
        #[cfg(any(test, feature = "test-support"))]
        REVEALED.with_borrow_mut(|revealed| revealed.push(path.to_owned()));
        return;
    }
    #[cfg(any(target_os = "macos", windows))]
    cx.reveal_path(path);
    #[cfg(target_os = "linux")]
    if let Some(desktop) = cx.try_global::<Desktop>() {
        (desktop.reveal)(path, cx);
    }
}
