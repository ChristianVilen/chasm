use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, AssetSource, GraphicalEnvironment, WindowingModes, WindowingRequest};

/// The app icon for X11's `_NET_WM_ICON`, which panels and window switchers
/// show for a window when no desktop entry matches it. Wayland ignores it
/// and finds the icon through the desktop entry its app ID names.
pub fn window_icon() -> Option<Arc<image::RgbaImage>> {
    static ICON: LazyLock<Option<Arc<image::RgbaImage>>> = LazyLock::new(|| {
        let png = include_bytes!("../../../assets/icon/chasm-128.png");
        image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .ok()
            .map(|icon| Arc::new(icon.into_rgba8()))
    });
    ICON.clone()
}

/// Names who draws the window's frame, `client` or `server`, over
/// `ui.window_decorations`.
pub const DECORATIONS_ENV: &str = "CHASM_WINDOW_DECORATIONS";

/// Who the window asks to draw its title bar and frame: [`DECORATIONS_ENV`]
/// when it names one, else `channel`'s `ui.window_decorations` in the config
/// file as it is now. The compositor has the last word; the window follows
/// what it grants.
pub fn window_decorations(channel: &str) -> gpui::WindowDecorations {
    let env = std::env::var(DECORATIONS_ENV)
        .ok()
        .filter(|v| !v.is_empty());
    let setting = env
        .as_deref()
        .and_then(|value| {
            let parsed = chasm_config::WindowDecorations::parse(value);
            if parsed.is_none() {
                eprintln!("chasm-app: {DECORATIONS_ENV}={value:?} is not client or server");
            }
            parsed
        })
        .or_else(|| configured_decorations(channel))
        .unwrap_or_default();
    match setting {
        chasm_config::WindowDecorations::Client => gpui::WindowDecorations::Client,
        chasm_config::WindowDecorations::Server => gpui::WindowDecorations::Server,
    }
}

fn configured_decorations(channel: &str) -> Option<chasm_config::WindowDecorations> {
    let home = chasm_core::os::home_dir()?;
    let path = chasm_config::path(|name| std::env::var_os(name), std::path::Path::new(&home));
    let text = std::fs::read_to_string(path).ok()?;
    let parsed = chasm_config::parse(&text, channel, std::path::Path::new(&home));
    Some(parsed.config?.ui.window_decorations)
}

fn display_diagnostic(env: &GraphicalEnvironment) -> Result<&'static str> {
    match env.guess_compositor() {
        "Wayland" => Ok("cannot connect to Wayland. Check WAYLAND_DISPLAY and XDG_RUNTIME_DIR"),
        "X11" => Ok(
            "cannot connect to X11. Check DISPLAY and X11 authorization in your graphical session",
        ),
        _ => bail!(
            "no Linux display. Launch chasm-app from a graphical session with WAYLAND_DISPLAY or DISPLAY set"
        ),
    }
}

/// GPUI's initial connection panics on a stale display and silently runs
/// headless without one. Its windowing transition returns the connection
/// error, so we can report it before starting any shell services.
pub fn run(
    assets: impl AssetSource,
    open: impl FnOnce(&mut App) -> Result<()> + 'static,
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
                let result = connect
                    .await
                    .context(diagnostic)
                    .and_then(|()| cx.update(open).context("open Chasm window"));
                if let Err(error) = result {
                    report.set(Some(error));
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    failure.take().map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_icon_decodes() {
        let icon = window_icon().unwrap();
        assert_eq!(icon.dimensions(), (128, 128));
    }

    #[test]
    fn a_desktop_launch_needs_at_least_one_nonempty_display_name() {
        let mut env = GraphicalEnvironment::default();
        assert!(display_diagnostic(&env).is_err());
        env.x11_display = Some("".into());
        env.wayland_display = Some("".into());
        assert!(display_diagnostic(&env).is_err());
        env.x11_display = Some(":0".into());
        assert!(display_diagnostic(&env).unwrap().contains("X11"));
        env.x11_display = None;
        env.wayland_display = Some("wayland-0".into());
        assert!(display_diagnostic(&env).unwrap().contains("Wayland"));
    }
}
