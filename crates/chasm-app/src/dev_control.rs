//! A control socket for agents checking a debug build, started only when
//! [`ENV`] is `1` (`scripts/demo-app --control`), in a debug build or one
//! with the `dev-control` feature (`scripts/bench`). It raises the window
//! above other apps' windows without activating the app, so the user keeps
//! the keyboard, types keys into the window through GPUI's own dispatch,
//! and reports the window's WindowServer number for `screencapture -l`.
//!
//! A client connects to [`SOCKET`] in the channel's runtime directory,
//! sends one line and reads one line back: `ok <fields>` or
//! `error <message>`. The lines:
//!
//! - `front [WxH] [passthrough] [corner]` floats the window above normal
//!   windows, optionally resizes its content to W×H points, and answers
//!   once a frame was drawn while visible, with what `info` answers. With
//!   `passthrough`, the real pointer's clicks go to the windows beneath it,
//!   though GPUI still sees it move over the window. With `corner`, the
//!   window moves to the bottom right of its screen, out of the way.
//! - `back` returns the window to the normal level, behind the others, and
//!   to the real pointer.
//! - `keys KEY...` types each key ([`Keystroke::parse`]'s syntax, e.g.
//!   `ctrl-f w`) as a press and a release, a frame apart.
//! - `move X Y` moves the pointer to (X, Y) points in the window's
//!   content, as a mouse move would, so hover state follows it.
//! - `click X Y [right|double|triple]` moves there, waits for a frame, then
//!   presses and releases the left (or right) button, or the left twice
//!   as a double click, or three times as a triple click. Points are
//!   inside the content.
//! - `drag X Y X2 Y2` moves to (X, Y), waits for a frame, then presses
//!   the left button there, moves to (X2, Y2) and releases it there, in
//!   one turn, as a flick too quick for a frame between does.
//! - `scroll X Y DX DY COUNT INTERVAL_MS` sends COUNT scroll events of
//!   (DX, DY) pixels at (X, Y), INTERVAL_MS apart, as a trackpad would;
//!   hover follows the pointer, so `move` there first.
//! - `type INTERVAL_MS KEY...` types the keys as `keys` does, but
//!   INTERVAL_MS apart without waiting for frames between them.
//! - `moves INTERVAL_MS X Y [X Y]...` moves the pointer through the points
//!   as `move` does, INTERVAL_MS apart, without waiting for frames.
//!   `scroll`, `type` and `moves` force no frames, so the window draws
//!   only what the input changes; they answer `sent=<count>
//!   max_late_ms=<latest an event went out after its time>`.
//! - `paste PATH|text:TEXT` pastes into the focused view as ⌘V would: the
//!   image file at PATH (by its extension) or the file's text, or TEXT,
//!   read through the editor's clipboard override, so the user's clipboard
//!   is left alone.
//! - `drop X Y PATH...` drops the files at (X, Y) as Finder would, without
//!   activating the app as a real drop does.
//! - `mark TEXT` prints `chasm-app: mark TEXT` to stderr, to cut the frame
//!   times `ZED_MEASUREMENTS=1` prints there into a run's parts.
//! - `info` answers `window=<number> x=<left> y=<top> frame=<W>x<H>
//!   width=<points> height=<points> scale=<backing scale> visible=<bool>
//!   active=<bool>`: the frame, title bar included, in screen points from
//!   the main screen's top left, then the content's size; active is
//!   whether the window has the keyboard, which the requests leave alone.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use chasm_core::channel::ChannelPaths;
use gpui::{
    AnyWindowHandle, App, AsyncApp, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, OperatingSystem, PlatformInput, Point, ScrollDelta, ScrollEvent,
    TouchPhase, Window, point, px, size,
};
use objc2::encode::{Encode, Encoding};
use objc2::msg_send;
use objc2::runtime::{AnyObject, Bool};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Starts the control socket when set to `1`.
pub const ENV: &str = "CHASM_DEV_CONTROL";
/// The socket's name in the channel's runtime directory.
pub const SOCKET: &str = "dev-control.sock";

/// How long `front` and `keys` wait for the window to show and draw.
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a client may take to send its request or read the answer.
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// With [`ENV`], lifts GPUI's frame rate cap for inactive windows when
/// `1`, so a controlled window draws at the display's rate like the active
/// window a user types into.
pub const UNTHROTTLED: &str = "CHASM_DEV_UNTHROTTLED";

pub fn unthrottled() -> bool {
    enabled() && std::env::var_os(UNTHROTTLED).is_some_and(|v| v == "1")
}

pub fn enabled() -> bool {
    (cfg!(debug_assertions) || cfg!(feature = "dev-control"))
        && std::env::var_os(ENV).is_some_and(|v| v == "1")
}

/// Serves the socket for `window` until the app quits.
pub fn start(paths: &ChannelPaths, window: AnyWindowHandle, cx: &mut App) -> Result<()> {
    let path = paths.socket_path(SOCKET)?;
    if UnixStream::connect(&path).is_ok() {
        bail!("another app serves {}", path.display());
    }
    // One left by a run that ended.
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    let (requests, incoming) =
        async_channel::unbounded::<(String, async_channel::Sender<String>)>();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            // A client that stalls doesn't hold up the next.
            let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
            let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
            let mut line = String::new();
            if BufReader::new(&stream)
                .take(4096)
                .read_line(&mut line)
                .is_err()
            {
                continue;
            }
            let (reply, answer) = async_channel::bounded(1);
            if requests
                .send_blocking((line.trim().to_owned(), reply))
                .is_err()
            {
                return;
            }
            let answer = answer
                .recv_blocking()
                .unwrap_or_else(|_| "error the app is closing".into());
            let _ = (&stream).write_all(format!("{answer}\n").as_bytes());
        }
    });
    // One request at a time, in order.
    cx.spawn(async move |cx| {
        while let Ok((line, reply)) = incoming.recv().await {
            let answer = match run(&line, window, cx).await {
                Ok(fields) => format!("ok {fields}"),
                Err(err) => format!("error {err:#}").replace('\n', " "),
            };
            let _ = reply.send(answer).await;
        }
    })
    .detach();
    eprintln!("chasm-app: dev control on {}", path.display());
    Ok(())
}

async fn run(line: &str, window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<String> {
    let mut words = line.split_whitespace();
    match (words.next(), words.collect::<Vec<_>>().as_slice()) {
        (Some("front"), rest) => {
            let usage = "usage: front [WxH] [passthrough] [corner]";
            let (mut content, mut passthrough, mut corner) = (None, false, false);
            for word in rest {
                match *word {
                    "passthrough" => passthrough = true,
                    "corner" => corner = true,
                    dims if content.is_none() && dims.contains('x') => {
                        content = Some(parse_size(dims)?)
                    }
                    _ => bail!(usage),
                }
            }
            let fronted = front(window, content, passthrough, corner, cx).await;
            if fronted.is_err() {
                // Not left over the user's work, or in the pointer's way.
                let _ = window.update(cx, |_, window, _| {
                    let _ = ignore_pointer(window, false);
                    let _ = float(window, false);
                });
            }
            fronted
        }
        (Some("back"), []) => {
            window.update(cx, |_, window, _| {
                let restored = ignore_pointer(window, false);
                float(window, false).and(restored)
            })??;
            Ok(String::new())
        }
        (Some("keys"), keys) if !keys.is_empty() => {
            let keys = parse_keys(keys)?;
            // Covered, it would take the first key and time out drawing.
            if !window.update(cx, |_, window, _| window.is_visible())? {
                bail!("the window is covered; run front first");
            }
            for key in keys {
                window.update(cx, |_, window, cx| {
                    window.dispatch_keystroke(key.clone(), cx);
                    // The prefix ignores another press of a key it took
                    // until that key is released.
                    release(key, window, cx);
                })?;
                // What the key opened is focused once it's drawn.
                drawn(window, cx).await?;
            }
            Ok(String::new())
        }
        (Some(verb @ ("move" | "click")), rest) => {
            let (at, button, clicks) = match (verb, rest) {
                ("move", [x, y]) => (parse_point(x, y)?, None, 0),
                ("click", [x, y]) => (parse_point(x, y)?, Some(MouseButton::Left), 1),
                ("click", [x, y, "right"]) => (parse_point(x, y)?, Some(MouseButton::Right), 1),
                ("click", [x, y, "double"]) => (parse_point(x, y)?, Some(MouseButton::Left), 2),
                ("click", [x, y, "triple"]) => (parse_point(x, y)?, Some(MouseButton::Left), 3),
                _ => bail!("usage: move X Y, or click X Y [right|double|triple]"),
            };
            visible_at(window, at, cx)?;
            let modifiers = Modifiers::default();
            window.update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: at,
                        pressed_button: None,
                        modifiers,
                    }),
                    cx,
                );
            })?;
            // What the pointer reveals is drawn, and can take the press.
            drawn(window, cx).await?;
            if let Some(button) = button {
                // One turn, as a click is: nothing redraws or moves between
                // the press and the release, and no button stays held.
                for click_count in 1..=clicks {
                    window.update(cx, |_, window, cx| {
                        window.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position: at,
                                modifiers,
                                click_count,
                                first_mouse: false,
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position: at,
                                modifiers,
                                click_count,
                            }),
                            cx,
                        );
                    })?;
                    // A second click lands on what the first one left.
                    drawn(window, cx).await?;
                }
            }
            Ok(String::new())
        }
        (Some("drag"), [x, y, x2, y2]) => {
            let (from, to) = (parse_point(x, y)?, parse_point(x2, y2)?);
            visible_at(window, from, cx)?;
            visible_at(window, to, cx)?;
            let modifiers = Modifiers::default();
            window.update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: from,
                        pressed_button: None,
                        modifiers,
                    }),
                    cx,
                );
            })?;
            drawn(window, cx).await?;
            let button = MouseButton::Left;
            window.update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position: from,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: to,
                        pressed_button: Some(button),
                        modifiers,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position: to,
                        modifiers,
                        click_count: 1,
                    }),
                    cx,
                );
            })?;
            drawn(window, cx).await?;
            Ok(String::new())
        }
        (Some("scroll"), [x, y, dx, dy, count, interval]) => {
            let at = parse_point(x, y)?;
            let delta = point(px(dx.parse()?), px(dy.parse()?));
            visible_at(window, at, cx)?;
            paced(window, count, interval, cx, |i, count, window, cx| {
                let touch_phase = match i {
                    0 => TouchPhase::Started,
                    i if i + 1 == count => TouchPhase::Ended,
                    _ => TouchPhase::Moved,
                };
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: at,
                        delta: ScrollDelta::Pixels(delta),
                        touch_phase,
                        ..Default::default()
                    }),
                    cx,
                );
            })
            .await
        }
        (Some("type"), [interval, keys @ ..]) if !keys.is_empty() => {
            let keys = parse_keys(keys)?;
            if !window.update(cx, |_, window, _| window.is_visible())? {
                bail!("the window is covered; run front first");
            }
            let count = keys.len().to_string();
            paced(window, &count, interval, cx, |i, _, window, cx| {
                let key = keys[i].clone();
                window.dispatch_keystroke(key.clone(), cx);
                release(key, window, cx);
            })
            .await
        }
        (Some("moves"), [interval, coords @ ..])
            if !coords.is_empty() && coords.len().is_multiple_of(2) =>
        {
            let points = coords
                .chunks(2)
                .map(|p| parse_point(p[0], p[1]))
                .collect::<Result<Vec<_>>>()?;
            for &at in &points {
                visible_at(window, at, cx)?;
            }
            let count = points.len().to_string();
            paced(window, &count, interval, cx, |i, _, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: points[i],
                        pressed_button: None,
                        modifiers: Modifiers::default(),
                    }),
                    cx,
                );
            })
            .await
        }
        (Some("paste"), [what, ..]) => {
            if !window.update(cx, |_, window, _| window.is_visible())? {
                bail!("the window is covered; run front first");
            }
            let rest = line.trim_start()["paste".len()..].trim_start();
            let item = match what.strip_prefix("text:") {
                Some(_) => gpui::ClipboardItem::new_string(rest["text:".len()..].to_owned()),
                None => clipboard_file(std::path::Path::new(rest))?,
            };
            cx.update(|cx| {
                cx.set_global(chasm_editor::ClipboardOverride(Some(item)));
            });
            let key = Keystroke::parse("cmd-v")?;
            window.update(cx, |_, window, cx| {
                window.dispatch_keystroke(key.clone(), cx);
                release(key, window, cx);
            })?;
            // Unread, it isn't left for a later paste of the user's.
            cx.update(|cx| cx.set_global(chasm_editor::ClipboardOverride(None)));
            drawn(window, cx).await?;
            Ok(String::new())
        }
        (Some("drop"), [x, y, files @ ..]) if !files.is_empty() => {
            let at = parse_point(x, y)?;
            visible_at(window, at, cx)?;
            let paths = gpui::ExternalPaths(files.iter().map(std::path::PathBuf::from).collect());
            window.update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::FileDrop(gpui::FileDropEvent::Entered {
                        position: at,
                        paths,
                    }),
                    cx,
                );
            })?;
            drawn(window, cx).await?;
            // The release a real drop sends, without its activating the app.
            window.update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: at,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
            })?;
            drawn(window, cx).await?;
            Ok(String::new())
        }
        (Some("mark"), text) if !text.is_empty() => {
            eprintln!("chasm-app: mark {}", text.join(" "));
            Ok(String::new())
        }
        (Some("info"), []) => info(window, cx),
        _ => bail!(
            "unknown request {line:?}; one of: front [WxH] [passthrough] [corner], back, \
             keys KEY..., move X Y, click X Y [right|double|triple], \
             scroll X Y DX DY COUNT INTERVAL_MS, type INTERVAL_MS KEY..., \
             moves INTERVAL_MS X Y [X Y]..., paste PATH|text:TEXT, drop X Y PATH..., \
             mark TEXT, info"
        ),
    }
}

/// Floats the window, lets the pointer through if asked, resizes it and
/// moves it to the corner if asked, and answers what `info` does once it
/// shows there.
async fn front(
    window: AnyWindowHandle,
    content: Option<(f32, f32)>,
    passthrough: bool,
    corner: bool,
    cx: &mut AsyncApp,
) -> Result<String> {
    window.update(cx, |_, window, _| -> Result<()> {
        // Before it comes forward, so it never takes a click meant for
        // what is beneath.
        ignore_pointer(window, passthrough)?;
        float(window, true)?;
        if let Some((w, h)) = content {
            window.resize(size(px(w), px(h)));
        }
        Ok(())
    })??;
    shown(window, content, cx).await?;
    if corner {
        // Once resized: a resize keeps the frame it started from.
        window.update(cx, |_, window, _| to_corner(window))??;
        shown(window, content, cx).await?;
    }
    info(window, cx)
}

/// Waits until the window is visible, at content size `content` if given,
/// and has drawn a frame since.
async fn shown(
    window: AnyWindowHandle,
    content: Option<(f32, f32)>,
    cx: &mut AsyncApp,
) -> Result<()> {
    // AppKit reports the new occlusion and size on later turns.
    let mut waited = Duration::ZERO;
    loop {
        let settled = window.update(cx, |_, window, _| {
            let viewport = window.viewport_size();
            window.is_visible()
                && content.is_none_or(|(w, h)| {
                    (f32::from(viewport.width) - w).abs() < 0.5
                        && (f32::from(viewport.height) - h).abs() < 0.5
                })
        })?;
        if settled {
            return drawn(window, cx).await;
        }
        if waited >= FRAME_TIMEOUT {
            bail!("the window did not become visible at the size asked for");
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
        waited += Duration::from_millis(50);
    }
}

/// Waits until a frame drawn after this call, which needs the window to be
/// visible: GPUI draws nothing while it's covered.
/// The clipboard as copying `path` in an app leaves it: an image's
/// bytes, or the file's text.
fn clipboard_file(path: &std::path::Path) -> Result<gpui::ClipboardItem> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let format = match path.extension().and_then(|e| e.to_str()) {
        Some("png") => Some(gpui::ImageFormat::Png),
        Some("jpg" | "jpeg") => Some(gpui::ImageFormat::Jpeg),
        Some("gif") => Some(gpui::ImageFormat::Gif),
        Some("webp") => Some(gpui::ImageFormat::Webp),
        Some("tif" | "tiff") => Some(gpui::ImageFormat::Tiff),
        Some("bmp") => Some(gpui::ImageFormat::Bmp),
        _ => None,
    };
    Ok(match format {
        Some(format) => gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(format, bytes)),
        None => gpui::ClipboardItem::new_string(String::from_utf8(bytes)?),
    })
}

async fn drawn(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<()> {
    // Next-frame callbacks run before that frame draws, so the second one
    // runs after the first's frame was drawn.
    for _ in 0..2 {
        let (done, frame) = async_channel::bounded(1);
        window.update(cx, |_, window, _| {
            window.refresh();
            window.on_next_frame(move |_, _| {
                let _ = done.try_send(());
            });
        })?;
        let timeout = cx.background_executor().timer(FRAME_TIMEOUT);
        futures_lite::future::or(
            async { frame.recv().await.map_err(|_| anyhow!("the window closed")) },
            async {
                timeout.await;
                Err(anyhow!(
                    "no frame drawn; is the window covered or minimized?"
                ))
            },
        )
        .await?;
    }
    Ok(())
}

fn info(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<String> {
    window.update(cx, |_, window, cx| {
        let ns_window = ns_window(window)?;
        // SAFETY: a live NSWindow, on the main thread.
        let number: isize = unsafe { msg_send![ns_window, windowNumber] };
        let viewport = window.viewport_size();
        let frame = screen_frame(ns_window)?;
        Ok(format!(
            "window={number} x={} y={} frame={}x{} width={} height={} scale={} visible={} \
             active={} spinners={}",
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
            f32::from(viewport.width),
            f32::from(viewport.height),
            window.scale_factor(),
            window.is_visible(),
            window.is_window_active(),
            crate::icons::visible_spinners(cx),
        ))
    })?
}

/// Fails unless the window is visible and `at` is inside its content.
fn visible_at(window: AnyWindowHandle, at: Point<gpui::Pixels>, cx: &mut AsyncApp) -> Result<()> {
    window.update(cx, |_, window, _| -> Result<()> {
        if !window.is_visible() {
            bail!("the window is covered; run front first");
        }
        let viewport = window.viewport_size();
        if at.x >= viewport.width || at.y >= viewport.height {
            bail!(
                "({}, {}) is outside the {}x{} content",
                f32::from(at.x),
                f32::from(at.y),
                f32::from(viewport.width),
                f32::from(viewport.height),
            );
        }
        Ok(())
    })?
}

fn parse_keys(keys: &[&str]) -> Result<Vec<Keystroke>> {
    keys.iter()
        .map(|k| Keystroke::parse_with_os(k, OperatingSystem::Mac).map_err(|e| anyhow!("{e}")))
        .collect()
}

/// Runs `send(i, count, ...)` for each i below `count`, at INTERVAL_MS
/// steps from now, and answers how many went out and how late the latest
/// was. Between events the app runs as it would between real ones.
/// Releases `key` once what its press set off has run, as a key let go of
/// after it went down: a view that heard the press and remembered the key
/// as held (an event its subscribers handle later) sees it come up.
fn release(key: Keystroke, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke: key }), cx);
    });
}

async fn paced(
    window: AnyWindowHandle,
    count: &str,
    interval: &str,
    cx: &mut AsyncApp,
    mut send: impl FnMut(usize, usize, &mut Window, &mut App),
) -> Result<String> {
    let count: usize = count.parse().context("COUNT is a whole number")?;
    let interval: f64 = interval.parse().context("INTERVAL_MS is a number")?;
    if !(1..=100_000).contains(&count) || !(0.0..=10_000.0).contains(&interval) {
        bail!("COUNT is 1 to 100000, INTERVAL_MS 0 to 10000");
    }
    let interval = Duration::from_secs_f64(interval / 1000.);
    let start = Instant::now();
    let mut max_late = Duration::ZERO;
    for i in 0..count {
        let due = start + interval * i as u32;
        let now = Instant::now();
        if due > now {
            cx.background_executor().timer(due - now).await;
        }
        max_late = max_late.max(Instant::now().saturating_duration_since(due));
        window.update(cx, |_, window, cx| send(i, count, window, cx))?;
    }
    Ok(format!(
        "sent={count} max_late_ms={:.1}",
        max_late.as_secs_f64() * 1000.
    ))
}

fn parse_size(dims: &str) -> Result<(f32, f32)> {
    let (w, h) = dims
        .split_once('x')
        .context("a size is WxH, e.g. 1100x720")?;
    let (w, h): (f32, f32) = (w.parse()?, h.parse()?);
    if !(w.is_finite() && h.is_finite() && w >= 1. && h >= 1.) {
        bail!("a size is at least 1x1");
    }
    Ok((w, h))
}

fn parse_point(x: &str, y: &str) -> Result<Point<gpui::Pixels>> {
    match (x.parse::<f32>(), y.parse::<f32>()) {
        (Ok(x), Ok(y)) if x.is_finite() && y.is_finite() && x >= 0. && y >= 0. => {
            Ok(point(px(x), px(y)))
        }
        _ => bail!("a point is two non-negative numbers of points, e.g. 40 120"),
    }
}

const NS_NORMAL_WINDOW_LEVEL: isize = 0;
const NS_FLOATING_WINDOW_LEVEL: isize = 3;

/// Floats `window` above normal windows and orders it to the front, or
/// returns it to the normal level behind the others.
fn float(window: &Window, floating: bool) -> Result<()> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread.
    unsafe {
        if floating {
            let minimized: Bool = msg_send![ns_window, isMiniaturized];
            if minimized.as_bool() {
                let _: () = msg_send![ns_window, deminiaturize: std::ptr::null::<AnyObject>()];
            }
            let _: () = msg_send![ns_window, setLevel: NS_FLOATING_WINDOW_LEVEL];
            // Unlike orderFront:, this works for an inactive app, and
            // leaves the key window where it is.
            let _: () = msg_send![ns_window, orderFrontRegardless];
        } else {
            let _: () = msg_send![ns_window, setLevel: NS_NORMAL_WINDOW_LEVEL];
            let _: () = msg_send![ns_window, orderBack: std::ptr::null::<AnyObject>()];
        }
    }
    Ok(())
}

/// Lets the real pointer through `window` to the windows beneath it, or
/// gives it back.
fn ignore_pointer(window: &Window, ignore: bool) -> Result<()> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread.
    unsafe {
        let _: () = msg_send![ns_window, setIgnoresMouseEvents: Bool::new(ignore)];
    }
    Ok(())
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

// SAFETY: the layouts and encodings of CoreGraphics' structs.
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}

/// `ns_window`'s frame, title bar included, in points from the top left of
/// the main screen, as CoreGraphics gives screen positions.
fn screen_frame(ns_window: &AnyObject) -> Result<CGRect> {
    // SAFETY: a live NSWindow, on the main thread; NSRect is a CGRect.
    unsafe {
        let frame: CGRect = msg_send![ns_window, frame];
        let screens: *mut AnyObject = msg_send![objc2::class!(NSScreen), screens];
        let screens = screens.as_ref().context("no screens")?;
        let main: *mut AnyObject = msg_send![screens, firstObject];
        let main = main.as_ref().context("no main screen")?;
        let main: CGRect = msg_send![main, frame];
        Ok(CGRect {
            origin: CGPoint {
                x: frame.origin.x,
                y: main.size.height - frame.origin.y - frame.size.height,
            },
            size: frame.size,
        })
    }
}

/// Moves `window` to the bottom right of its screen's visible frame.
fn to_corner(window: &Window) -> Result<()> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread; NSRect is a CGRect.
    unsafe {
        let screen: *mut AnyObject = msg_send![ns_window, screen];
        let screen = screen.as_ref().context("the window is on no screen")?;
        let visible: CGRect = msg_send![screen, visibleFrame];
        let frame: CGRect = msg_send![ns_window, frame];
        // Kept on the screen if it is wider than the screen.
        let origin = CGPoint {
            x: (visible.origin.x + visible.size.width - frame.size.width).max(visible.origin.x),
            y: visible.origin.y,
        };
        let _: () = msg_send![ns_window, setFrameOrigin: origin];
    }
    Ok(())
}

/// The NSWindow holding `window`'s view.
fn ns_window(window: &Window) -> Result<&AnyObject> {
    let handle = HasWindowHandle::window_handle(window).map_err(|e| anyhow!("{e}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        bail!("not an AppKit window");
    };
    // SAFETY: GPUI's view, alive as long as `window`, on the main thread.
    let ns_window: *mut AnyObject = unsafe {
        let view = handle.ns_view.cast::<AnyObject>().as_ref();
        msg_send![view, window]
    };
    // SAFETY: the view's window outlives the view.
    unsafe { ns_window.as_ref() }.context("the view has no window")
}
