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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev_control::{SOCKET, UNANSWERED, run};
    use chasm_core::channel::{Channel, ChannelPaths};
    use chasm_core::ipc::IpcStream;
    use gpui::{Context, Render, div, prelude::*, px, size};
    use std::cell::Cell;
    use std::io::{Read as _, Write as _};
    use std::rc::Rc;

    struct Label {
        renders: Rc<Cell<usize>>,
        pressed: bool,
    }

    impl Render for Label {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div()
                .size_full()
                .bg(gpui::black())
                .text_color(gpui::white())
                .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                    this.pressed = true;
                    cx.notify();
                }))
                .when(self.pressed, |d| d.child("Chasm"))
        }
    }

    #[test]
    fn delivers_frames_and_captures_input_at_the_resized_bounds() {
        let mut app = context();
        let renders = Rc::new(Cell::new(0));
        let window = app
            .open_window(size(px(100.), px(50.)), |_, cx| {
                cx.new(|_| Label {
                    renders: renders.clone(),
                    pressed: false,
                })
            })
            .unwrap()
            .into();
        let mut cx = app.update(|cx| cx.to_async());
        let idle = renders.get();
        request_frame(window, &mut cx).unwrap();
        assert_eq!(renders.get(), idle);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.png");
        let (done, result) = async_channel::bounded(1);
        app.update(|cx| {
            cx.spawn(async move |cx| {
                assert!(run("front", window, cx).await.is_err());
                run("back", window, cx).await.unwrap();
                run("move 75 30", window, cx).await.unwrap();
                let info = run("size 200x80", window, cx).await.unwrap();
                let pointer = window
                    .update(cx, |_, window, _| window.mouse_position())
                    .unwrap();
                assert_eq!(pointer, gpui::point(px(75.), px(30.)));
                assert!(info.contains("window=0 x=0 y=0 frame=200x80 width=200 height=80"));
                assert!(info.contains("scale=2 visible=false active=false"));
                run("click 150 60", window, cx).await.unwrap();
                let capture = format!("capture {}", path.display());
                assert_eq!(
                    run(&capture, window, cx).await.unwrap(),
                    "width=400 height=160"
                );
                let image = image::open(path).unwrap().to_rgba8();
                assert_eq!(image.dimensions(), (400, 160));
                // Only the label revealed by the click has light pixels.
                assert!(image.pixels().filter(|p| p[0] > 128).count() > 25);
                done.try_send(()).unwrap();
            })
            .detach();
        });
        app.advance_clock(Duration::from_secs(1));
        result.try_recv().unwrap();
    }

    #[test]
    fn drives_paced_input_until_close_without_sending_early_during_catch_up() {
        let mut app = HeadlessAppContext::new(Arc::new(gpui::NoopTextSystem::new()));
        let window = app
            .open_window(size(px(100.), px(50.)), |_, cx| cx.new(|_| gpui::Empty))
            .unwrap();
        let (done, result) = async_channel::bounded(1);
        app.update(|cx| {
            cx.spawn(async move |cx| {
                let start = Instant::now();
                run("moves 50 1 1 2 2", window.into(), cx).await.unwrap();
                done.try_send(start.elapsed()).unwrap();
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .unwrap();
            })
            .detach();
        });
        drive(&mut app, || true);
        assert_eq!(app.update(|cx| cx.windows().len()), 1);
        app.advance_clock(Duration::from_millis(100));
        drive(&mut app, || false);
        assert!(app.update(|cx| cx.windows().is_empty()));
        assert!(result.try_recv().unwrap() >= Duration::from_millis(50));
    }

    #[test]
    fn quitting_leaves_the_loop_with_a_window_open() {
        let mut app = HeadlessAppContext::new(Arc::new(gpui::NoopTextSystem::new()));
        app.open_window(size(px(100.), px(50.)), |_, cx| cx.new(|_| gpui::Empty))
            .unwrap();
        app.update(crate::dev_control::quit);
        drive(&mut app, leaving);
        assert_eq!(app.update(|cx| cx.windows().len()), 1);
    }

    #[test]
    fn quitting_answers_the_request_under_way_first() {
        let mut app = HeadlessAppContext::new(Arc::new(gpui::NoopTextSystem::new()));
        let window = app
            .open_window(size(px(100.), px(50.)), |_, cx| cx.new(|_| gpui::Empty))
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let channel = Channel::parse("test-control").unwrap();
        let mut paths = ChannelPaths::new(channel, tmp.path(), uid);
        paths.runtime_dir = tmp.path().to_owned();
        app.update(|cx| crate::dev_control::start(&paths, window.into(), cx))
            .unwrap();
        let mut client = IpcStream::connect(paths.socket_path(SOCKET).unwrap()).unwrap();
        client.write_all(b"frame\n").unwrap();
        while UNANSWERED.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        app.update(crate::dev_control::quit);
        drive(&mut app, leaving);
        // The process would end here.
        client.set_nonblocking(true).unwrap();
        let mut answer = String::new();
        let _ = client.read_to_string(&mut answer);
        assert!(answer.starts_with("ok "), "{answer:?}");
    }

    #[test]
    fn startup_errors_return_without_entering_the_loop() {
        let err = run_headless(|_| bail!("bind failed")).unwrap_err();
        assert_eq!(err.root_cause().to_string(), "bind failed");
    }
}
