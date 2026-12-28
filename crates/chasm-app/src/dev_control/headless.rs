//! Linux capture uses GPUI's test platform with a real WGPU renderer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::ScreenFrame;
use anyhow::{Context, Result, bail};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, HeadlessAppContext, Pixels, Size, Window,
    WindowOptions,
};

fn context() -> HeadlessAppContext {
    HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::icons::Assets),
        gpui_platform::current_headless_renderer,
    )
}

/// Set by a signal to leave the drive loop at once.
static STOP: AtomicBool = AtomicBool::new(false);

/// Set by `quit` to leave the drive loop.
static QUIT: AtomicBool = AtomicBool::new(false);

/// Leaves the drive loop, which `App::quit` doesn't on the test platform.
pub(super) fn quit() {
    QUIT.store(true, Ordering::Relaxed);
}

/// Whether to leave the drive loop. The test scheduler runs background work
/// on this thread and in any order, so a request that makes the app quit can
/// get there before its own answer: a quit waits for that. Every request
/// ends, as waiting for a frame gives up in time.
fn leaving() -> bool {
    STOP.load(Ordering::Relaxed)
        || QUIT.load(Ordering::Relaxed) && super::UNANSWERED.load(Ordering::SeqCst) == 0
}

pub(crate) fn run_headless(init: impl FnOnce(&mut App) -> Result<()>) -> Result<()> {
    let mut app = context();
    app.update(init).context("start headless demo")?;
    // Installed once for the life of this process. A second signal can
    // still terminate it if shutdown stalls.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        signal_hook::flag::register_conditional_default(signal, &STOP)?;
        signal_hook::flag::register(signal, &STOP)?;
    }
    drive(&mut app, leaving);
    Ok(())
}

fn drive(app: &mut HeadlessAppContext, leaving: impl Fn() -> bool) {
    // TestPlatform::quit is a no-op. Leave the loop on the last close or
    // demo teardown so dropping the context runs GPUI's shutdown handlers.
    let mut last = Instant::now();
    while !leaving()
        && app.update(|cx| !cx.windows().is_empty() || crate::app_window::keeps_running(cx))
    {
        // advance_clock drains ready tasks and visits every intervening timer.
        // Include time spent doing work, but bound catch-up after a stall.
        let now = Instant::now();
        app.advance_clock((now - last).min(Duration::from_millis(100)));
        last = now;
        // The scheduler unparks this thread for incoming work.
        std::thread::park_timeout(Duration::from_millis(5));
    }
}

pub(super) fn resize(window: &mut Window, size: Size<Pixels>, cx: &mut App) {
    // TestWindow updates its bounds without a resize event. bounds_changed
    // reads the platform pointer, which is always (0, 0) on TestWindow.
    let pointer = window.mouse_position();
    window.resize(size);
    window.bounds_changed(cx);
    if window.mouse_position() != pointer {
        window.simulate_mouse_move(pointer, cx);
    }
}

/// Has GPUI's test platform make `window` the active one, or not, and waits
/// until the window's observers were told.
pub(super) async fn set_active(
    window: AnyWindowHandle,
    active: bool,
    cx: &mut AsyncApp,
) -> Result<()> {
    let (was, pointer) = window.update(cx, |_, window, _| {
        (window.is_window_active(), window.mouse_position())
    })?;
    if was == active {
        return Ok(());
    }
    // The platform takes the state from a window only to give it to another.
    let other = if active {
        None
    } else {
        let options = WindowOptions {
            focus: false,
            show: false,
            ..Default::default()
        };
        Some(cx.open_window(options, |_, cx| cx.new(|_| gpui::Empty))?)
    };
    let next = other.map_or(window, Into::into);
    next.update(cx, |_, window, _| window.activate_window())?;
    let mut waited = Duration::ZERO;
    let changed = loop {
        if window.update(cx, |_, window, _| window.is_window_active())? == active {
            break true;
        }
        if waited >= super::FRAME_TIMEOUT {
            break false;
        }
        cx.background_executor().timer(super::TICK).await;
        waited += super::TICK;
    };
    if let Some(other) = other {
        other.update(cx, |_, window, _| window.remove_window())?;
    }
    if !changed {
        bail!("the window did not change");
    }
    // The change moved the pointer to (0, 0), as in `resize`.
    window.update(cx, |_, window, cx| {
        if window.mouse_position() != pointer {
            window.simulate_mouse_move(pointer, cx);
        }
    })
}

pub(super) fn request_frame(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<()> {
    window.update(cx, |_, window, cx| {
        // Test mode draws dirty windows when the update flushes. An idle
        // tick only needs to deliver outstanding next-frame callbacks.
        window.simulate_next_frame(cx);
    })
}

pub(super) fn ordered_in(_: &Window) -> Result<bool> {
    Ok(false)
}

pub(super) fn hide(_: &Window) -> Result<()> {
    Ok(())
}

const HIDDEN_ONLY: &str = "the Linux demo is offscreen only";

pub(super) fn float(_: &Window) -> Result<()> {
    bail!(HIDDEN_ONLY)
}

pub(super) fn ignore_pointer(_: &Window, _: bool) -> Result<()> {
    bail!(HIDDEN_ONLY)
}

pub(super) fn to_corner(_: &Window) -> Result<()> {
    bail!(HIDDEN_ONLY)
}

pub(super) fn screen_frame(window: &Window) -> Result<ScreenFrame> {
    let size = window.viewport_size();
    Ok(ScreenFrame {
        number: 0,
        x: 0.,
        y: 0.,
        width: f32::from(size.width).into(),
        height: f32::from(size.height).into(),
        // GPUI's test window reports Visible even with show=false.
        visible: false,
    })
}
