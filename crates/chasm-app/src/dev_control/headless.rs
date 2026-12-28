//! Linux capture uses GPUI's test platform with a real WGPU renderer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::ScreenFrame;
use anyhow::{Context, Result, bail};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Pixels, Size, Task, TestAppContext, Window,
    WindowOptions,
};

fn context() -> TestAppContext {
    TestAppContext::builder()
        .with_text_system(Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new(
            "DejaVu Sans",
        )))
        .with_assets(Arc::new(crate::icons::Assets))
        .with_renderer_factory(gpui_platform::current_headless_renderer)
        .build()
}

/// Set by a signal to leave the drive loop at once.
static STOP: AtomicBool = AtomicBool::new(false);

/// Set by `quit` to leave the drive loop.
static QUIT: AtomicBool = AtomicBool::new(false);

/// Set by `request_frame` for a tick at once.
static FRAME: AtomicBool = AtomicBool::new(false);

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

pub(crate) fn run_headless(init: impl FnOnce(&mut App) -> Task<Result<()>>) -> Result<()> {
    let app = context();
    // Installed once for the life of this process. A second signal can
    // still terminate it if shutdown stalls.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        signal_hook::flag::register_conditional_default(signal, &STOP)?;
        signal_hook::flag::register(signal, &STOP)?;
    }
    let (done, started) = async_channel::bounded(1);
    app.update(|cx| {
        let starting = init(cx);
        cx.spawn(async move |_| {
            let _ = done.send(starting.await).await;
        })
        .detach();
    });
    drive(&app, |_| leaving() || !started.is_empty());
    if let Ok(result) = started.try_recv() {
        result.context("start headless demo")?;
    }
    // TestPlatform::quit doesn't end this loop. Leave it on the last close or
    // demo teardown so dropping the context runs GPUI's shutdown handlers.
    drive(&app, |app| {
        leaving() || app.read(|cx| cx.windows().is_empty() && !crate::app_window::keeps_running(cx))
    });
    Ok(())
}

/// Runs the app until `done`, with a display tick every [`super::TICK`] and
/// when `request_frame` asks for one.
fn drive(app: &TestAppContext, done: impl Fn(&TestAppContext) -> bool) {
    let mut last = Instant::now();
    let mut ticked = last;
    while !done(app) {
        // advance_clock drains ready tasks and visits every intervening timer.
        // Include time spent doing work, but bound catch-up after a stall.
        let now = Instant::now();
        app.advance_clock((now - last).min(Duration::from_millis(100)));
        last = now;
        let due = now - ticked >= super::TICK || FRAME.swap(false, Ordering::Relaxed);
        if due {
            ticked = now;
        }
        // The scheduler unparks this thread for incoming work, but not for a
        // timer, such as that of a request looking for the frame it asked for.
        let drew = due && app.run_frame();
        std::thread::park_timeout(Duration::from_millis(if drew { 1 } else { 5 }));
    }
}

pub(super) fn resize(window: &mut Window, size: Size<Pixels>, cx: &mut App) {
    let pointer = window.mouse_position();
    window.resize(size);
    // The resize event, which comes once this task yields, reads the platform
    // pointer, and that is always (0, 0) on TestWindow.
    window
        .spawn(cx, async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let _ = cx.update(|window, cx| {
                if window.mouse_position() != pointer {
                    window.dispatch_mouse_move(pointer, cx);
                }
            });
        })
        .detach();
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
        Some(
            cx.open_window(options, |_, cx| cx.new(|_| gpui::Empty))
                .await?,
        )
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
            window.dispatch_mouse_move(pointer, cx);
        }
    })
}

/// The drive loop delivers the window's frames.
pub(super) fn request_frame(_: AnyWindowHandle, _: &mut AsyncApp) -> Result<()> {
    FRAME.store(true, Ordering::Relaxed);
    Ok(())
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
