use std::cell::Cell;
use std::ffi::OsString;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{
    App, AssetSource, BgraImage, GraphicalEnvironment, Task, WindowingModes, WindowingRequest,
};

/// The app icon for X11's `_NET_WM_ICON`, which panels and window switchers
/// show for a window when no desktop entry matches it. Wayland ignores it
/// and finds the icon through the desktop entry its app ID names.
pub fn window_icon() -> Option<Arc<BgraImage>> {
    static ICON: LazyLock<Option<Arc<BgraImage>>> =
        LazyLock::new(|| BgraImage::from_rgba(icon()?).ok().map(Arc::new));
    ICON.clone()
}

/// The app icon's pixels.
pub fn icon() -> Option<image::RgbaImage> {
    let png = include_bytes!("../../../assets/icon/chasm-128.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()
        .map(image::DynamicImage::into_rgba8)
}

/// Who the window asks to draw its title bar and frame
/// ([`crate::titlebar::decorations_setting`]). The compositor has the last
/// word; the window follows what it grants.
pub fn window_decorations(channel: &str) -> gpui::WindowDecorations {
    match crate::titlebar::decorations_setting(channel) {
        chasm_config::WindowDecorations::Client => gpui::WindowDecorations::Client,
        chasm_config::WindowDecorations::Server => gpui::WindowDecorations::Server,
    }
}

fn display_diagnostic(env: &GraphicalEnvironment) -> Result<&'static str> {
    let named = |display: &Option<OsString>| display.as_ref().is_some_and(|d| !d.is_empty());
    if named(&env.wayland_display) {
        Ok("cannot connect to Wayland. Check WAYLAND_DISPLAY and XDG_RUNTIME_DIR")
    } else if named(&env.x11_display) {
        Ok("cannot connect to X11. Check DISPLAY and X11 authorization in your graphical session")
    } else {
        bail!(
            "no Linux display. Launch chasm-app from a graphical session with WAYLAND_DISPLAY or DISPLAY set"
        )
    }
}

/// GPUI's initial connection panics on a stale display and silently runs
/// headless without one. Its windowing transition returns the connection
/// error, so we can report it before starting any shell services.
pub fn run(
    assets: impl AssetSource,
    open: impl FnOnce(&mut App) -> Task<Result<()>> + 'static,
) -> Result<()> {
    // GPUI drops the inherited connection when starting headless. Never
    // silently substitute a different compositor from WAYLAND_DISPLAY.
    ensure!(
        std::env::var_os("WAYLAND_SOCKET").is_none_or(|v| v.is_empty()),
        "inherited WAYLAND_SOCKET is unsupported. Launch chasm-app from a desktop session using WAYLAND_DISPLAY or DISPLAY"
    );
    let mut environment = GraphicalEnvironment::detect();
    let diagnostic = display_diagnostic(&environment)?;
    environment.activation_token = std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|v| !v.is_empty());
    let failure = Rc::new(Cell::new(None));
    let report = failure.clone();
    gpui_platform::linux(WindowingModes::all())
        .with_windowing(WindowingRequest::Headless)
        .with_assets(assets)
        .run(move |cx| {
            let connect = cx.request_windowing(WindowingRequest::Windowed(environment));
            cx.spawn(async move |cx| {
                let result = match connect.await.context(diagnostic) {
                    Ok(()) => cx.update(open).await.context("open Chasm window"),
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    report.set(Some(error));
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    failure.take().map_or(Ok(()), Err)
}
