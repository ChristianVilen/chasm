//! A control socket for agents checking a debug build, started only when
//! [`ENV`] is `1` (`scripts/demo-app --control`), in a debug build or one
//! with the `dev-control` feature (`scripts/bench`). The app it controls
//! stays off the user's screen: it has no Dock icon, never activates, and
//! only macOS supports showing the window with `front`. Input goes into
//! the window through GPUI's own dispatch. No display link ticks a hidden
//! window, so dev control ticks it as one would, through AppKit on macOS
//! or GPUI's headless frame callbacks on Linux. `capture` saves what it draws.
//!
//! A client connects to [`SOCKET`] in the channel's runtime directory,
//! sends one line and reads one line back: `ok <fields>` or
//! `error <message>`. The lines:
//!
//! - `frame` answers what `info` does once a frame was drawn.
//! - `size WxH` resizes the window's content to W×H points, left hidden,
//!   and answers what `info` does once a frame was drawn at that size.
//! - `front [WxH] [passthrough] [corner]` shows the window, floating above
//!   other apps' windows, for a user who asked to watch; it optionally
//!   resizes as `size` does, and answers once a frame was drawn while
//!   visible. With `passthrough`, the real pointer's clicks go to the
//!   windows beneath it, though GPUI still sees it move over the window.
//!   With `corner`, the window moves to the bottom right of its screen.
//! - `active` and `inactive`, headless on Linux only, make the window the
//!   one with the keyboard, or not, with the events a real change has, and
//!   answer what `info` does once a frame was drawn since.
//! - `back` hides the window again and gives it back the real pointer.
//! - `keys KEY...` types each key ([`Keystroke::parse`]'s syntax, e.g.
//!   `ctrl-f w`) as a press and a release, a frame apart.
//! - `move X Y [cmd]` moves the pointer to (X, Y) points in the window's
//!   content, as a mouse move would, so hover state follows it. With
//!   `cmd`, ⌘ is held.
//! - `click X Y [right|double|triple] [cmd]` moves there, waits for a frame,
//!   then presses and releases the left (or right) button, or the left
//!   twice as a double click, or three times as a triple click. Points are
//!   inside the content. With `cmd`, ⌘ is held throughout.
//! - In a hidden debug window, `wait-id ID` waits up to three seconds
//!   for a unique, unclipped [target] whose center accepts mouse input,
//!   and answers its bounds in points: `x= y= width= height=`.
//!   `click-id ID` also moves to its center and clicks there if the ID
//!   still has those bounds after hover.
//! - `close` closes the window as its close button does, saving drafts
//!   first; `windows` answers `count=<open windows>`; `reopen` opens the
//!   window again as clicking the Dock icon does, if none is open, and
//!   answers what `info` does once it was drawn. Requests go to whichever
//!   shell window is open.
//! - `badge` answers the Dock badge's label, empty for none.
//! - `clipboard` answers the clipboard's text as a JSON string, or `null`
//!   when it holds none.
//! - `opened` answers the URLs the app was asked to open in the user's own
//!   application, oldest first, space separated. Under dev control it
//!   opens none ([`open_url`] records them), as a demo must not launch
//!   the user's browser.
//! - `edited` answers the files the app was asked to open in the editor,
//!   oldest first, space separated, each as `PATH` or `PATH:LINE`. Under
//!   dev control it starts no editor.
//! - `drag X Y X2 Y2` moves to (X, Y), waits for a frame, then presses
//!   the left button there, moves to (X2, Y2) and releases it there, in
//!   one turn, as a flick too quick for a frame between does.
//! - `drag X Y X2 Y2 hold` presses there, moves to (X2, Y2) with a frame
//!   after the drag starts and another once it is there, and keeps the
//!   button down, so a shot shows the drag; `release X Y` lets it go.
//! - `press X Y` presses there and keeps the button down, with the pointer
//!   still; `move` and `release` go on from there.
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
//!   image file at PATH (by its extension), the video file at PATH as
//!   Finder copies it, or the file's text, or TEXT,
//!   read through the editor's clipboard override, so the user's clipboard
//!   is left alone. `paste-as-text` pastes it as ⇧⌘V would.
//! - `drop X Y PATH...` drops the files at (X, Y) as Finder would, without
//!   activating the app as a real drop does.
//! - `capture PATH`, in a build with the `demo-capture` feature, draws
//!   the window and saves the frame to PATH as a PNG at the backing scale,
//!   shown or not, without the title bar's traffic lights or the shadow,
//!   and answers `width=<pixels> height=<pixels>`.
//! - `capture-keys DIR N MS KEY...`, in a build with the `demo-capture`
//!   feature, presses the keys, draws the next N frames, back to back if
//!   MS is 0, else MS milliseconds apart, letting what arrives meanwhile
//!   in, and saves each to DIR/NN.png as `capture` does, then releases
//!   the keys: how what they open appears, from the first frame in
//!   00.png.
//! - `capture-click DIR N MS X Y [double]`, in the same build, moves to
//!   (X, Y), presses the left button there and saves that frame as
//!   DIR/00.png, then releases it and saves the next N-1 as `capture-keys`
//!   does: what a click changes, press included. `double` presses again
//!   after five more frames. The PNGs are written once all are drawn, so
//!   writing one doesn't hold up the next.
//! - `device says FILE|booting STEP...|problem MESSAGE... [| HINT...]`
//!   opens the device pane of the selected worktree in that state, and
//!   `device run DEVICE_ID RUN_ID` shows the run a device shim serves.
//!   `device turn portrait|landscape`, `focus` and `close` do as they say.
//!   Each, and `device state`, answers what the pane is at.
//! - `mark TEXT` prints `chasm-app: mark TEXT` to stderr, to cut the frame
//!   times `ZED_MEASUREMENTS=1` prints there into a run's parts.
//! - `update ARGS...` reads or drives the updater (`crate::updates::control`):
//!   `update state` answers `phase=… check=… offer=… seen=… held=…
//!   newer=… current=… updated_from=… item=…`; `update check`, `open`,
//!   `whats-new` and `restart` do what the user would; `update fake …`
//!   puts it in a state the network or the installer would, and answers
//!   the state after.
//! - `info` answers `window=<number> x=<left> y=<top> frame=<W>x<H>
//!   width=<points> height=<points> scale=<backing scale> visible=<bool>
//!   active=<bool>`: the frame, title bar included, in screen points from
//!   the main screen's top left, then the content's size; active is
//!   whether the window has the keyboard, which only `active` and
//!   `inactive` change.

use chasm_core::ipc::{IpcListener, IpcStream};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use chasm_core::channel::ChannelPaths;
use gpui::{
    AnyWindowHandle, App, AsyncApp, Bounds, Hitbox, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollEvent, SharedString, Styled, TouchPhase, Window, point, px, size,
};

#[cfg_attr(target_os = "macos", path = "dev_control/appkit.rs")]
#[cfg_attr(
    all(target_os = "linux", feature = "demo-capture"),
    path = "dev_control/headless.rs"
)]
#[cfg_attr(
    not(any(
        target_os = "macos",
        all(target_os = "linux", feature = "demo-capture")
    )),
    path = "dev_control/other.rs"
)]
mod platform;
#[cfg(all(target_os = "linux", feature = "demo-capture"))]
pub(crate) use platform::run_headless;
use platform::{float, hide, ignore_pointer, ordered_in, request_frame, to_corner};

/// Native frame in screen points, or the offscreen viewport at (0, 0).
struct ScreenFrame {
    number: isize,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    visible: bool,
}

/// Starts the control socket when set to `1`.
pub const ENV: &str = "CHASM_DEV_CONTROL";
/// The socket's name in the channel's runtime directory.
pub const SOCKET: &str = "dev-control.sock";

/// How long the requests wait for the window to show, resize and draw.
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);
/// How often a hidden window is ticked, as a 60 Hz display would. A tick
/// with nothing to draw draws nothing.
const TICK: Duration = Duration::from_micros(16_667);
/// How long a client may take to send its request or read the answer.
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long `start` waits for another app on the socket to quit.
const QUIT_GRACE: Duration = Duration::from_secs(5);

/// With [`ENV`], lifts GPUI's frame rate cap for inactive windows when
/// `1`, so a controlled window draws at the display's rate like the active
/// window a user types into.
pub const UNTHROTTLED: &str = "CHASM_DEV_UNTHROTTLED";

pub fn unthrottled() -> bool {
    enabled() && std::env::var_os(UNTHROTTLED).is_some_and(|v| v == "1")
}

/// URLs [`open_url`] was asked to open.
static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Opens `url` in the user's own application, or under dev control only
/// notes it, for `opened` to tell.
pub fn open_url(url: &str, cx: &App) {
    if enabled() {
        eprintln!("chasm-app: open url {url}");
        OPENED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(url.to_owned());
    } else {
        #[cfg(any(target_os = "macos", windows))]
        cx.open_url(url);
        #[cfg(target_os = "linux")]
        crate::shell::open_url(url, cx);
    }
}

/// Paths [`reveal`] was asked to show.
static REVEALED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Notes that `path` would be revealed, for `revealed` to tell.
pub fn reveal(path: &std::path::Path) {
    eprintln!("chasm-app: reveal {}", path.display());
    REVEALED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(path.display().to_string());
}

/// Files [`edited`] was told of, as `PATH` or `PATH:LINE`.
static EDITED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Notes that `path` was asked to open in the editor at `line`, for
/// `edited` to tell.
pub fn edited(path: &std::path::Path, line: Option<u32>) {
    let shown = match line {
        Some(line) => format!("{}:{line}", path.display()),
        None => path.display().to_string(),
    };
    eprintln!("chasm-app: edit {shown}");
    EDITED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(shown);
}

/// The files the next file dialog answers with, as `pick` queued them.
static PICKED: std::sync::Mutex<Option<Vec<std::path::PathBuf>>> = std::sync::Mutex::new(None);

/// The files `pick` queued for the next file dialog, taken.
pub fn take_picked() -> Option<Vec<std::path::PathBuf>> {
    PICKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

pub fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        (cfg!(debug_assertions) || cfg!(feature = "dev-control"))
            && std::env::var_os(ENV).is_some_and(|v| v == "1")
    })
}

/// Whether `window` counts as on screen for what pauses while it isn't
/// (terminal frames, clocks, spinners): a controlled window always does,
/// since dev control draws it and takes its pictures hidden.
pub fn shown(window: &Window) -> bool {
    enabled() || window.is_visible()
}

/// How many requests are read and not yet answered.
static UNANSWERED: AtomicUsize = AtomicUsize::new(0);

/// Counts a request in [`UNANSWERED`] while it lives.
struct Unanswered;

impl Unanswered {
    fn new() -> Self {
        UNANSWERED.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        UNANSWERED.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Quits the app. Headless on Linux, where `App::quit` does nothing, a
/// controlled app leaves its run loop instead, once it has answered the
/// request under way.
pub fn quit(cx: &mut App) {
    #[cfg(all(target_os = "linux", feature = "demo-capture"))]
    platform::quit();
    cx.quit();
}

/// Serves the socket for `window` until the app quits.
pub fn start(paths: &ChannelPaths, window: AnyWindowHandle, cx: &mut App) -> Result<()> {
    let path = paths.socket_path(SOCKET)?;
    // An app that restarted itself starts while the one it replaces may
    // still be quitting.
    let deadline = Instant::now() + QUIT_GRACE;
    while IpcStream::connect(&path).is_ok() {
        if Instant::now() >= deadline {
            bail!("another app serves {}", path.display());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // One left by a run that ended.
    let _ = std::fs::remove_file(&path);
    let listener = IpcListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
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
            let _unanswered = Unanswered::new();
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
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            // The app may outlive its window and open another.
            let Some(window) = current(cx) else {
                continue;
            };
            match window.update(cx, |_, window, _| ordered_in(window)) {
                Err(_) => {}
                Ok(Ok(false)) => {
                    let _ = request_frame(window, cx);
                }
                Ok(_) => {}
            }
        }
    })
    .detach();
    // One request at a time, in order.
    cx.spawn(async move |cx| {
        while let Ok((line, reply)) = incoming.recv().await {
            let window = current(cx).unwrap_or(window);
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

/// The shell's window, if one is open.
fn current(cx: &mut AsyncApp) -> Option<AnyWindowHandle> {
    cx.update(|cx| crate::app_window::current(cx).map(Into::into))
}

async fn run(line: &str, window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<String> {
    let mut words = line.split_whitespace();
    match (words.next(), words.collect::<Vec<_>>().as_slice()) {
        (Some("close"), []) => {
            window.update(cx, |_, window, cx| {
                crate::actions::Actions::close_window(window, cx)
            })?;
            Ok(String::new())
        }
        (Some("reopen"), []) => {
            let window = cx
                .update(crate::app_window::show)
                .ok_or_else(|| anyhow!("no window opened"))?;
            drawn(window.into(), cx).await?;
            info(window.into(), cx)
        }
        (Some("windows"), []) => Ok(format!("count={}", cx.update(|cx| cx.windows().len()))),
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
                let _ = window.update(cx, |_, window, _| hide(window));
            }
            fronted
        }
        (Some("back"), []) => {
            window.update(cx, |_, window, _| hide(window))??;
            Ok(String::new())
        }
        (Some(state @ ("active" | "inactive")), []) => {
            platform::set_active(window, state == "active", cx).await?;
            drawn(window, cx).await?;
            info(window, cx)
        }
        (Some("size"), [dims]) => {
            let content = parse_size(dims)?;
            window.update(cx, |_, window, cx| {
                platform::resize(window, size(px(content.0), px(content.1)), cx);
            })?;
            settled(window, Some(content), false, cx).await?;
            info(window, cx)
        }
        (Some("frame"), []) => {
            drawn(window, cx).await?;
            info(window, cx)
        }
        #[cfg(not(feature = "demo-capture"))]
        (Some("capture"), _) => {
            bail!("capture needs chasm-app built with --features demo-capture")
        }
        #[cfg(feature = "demo-capture")]
        (Some("capture"), [_, ..]) => {
            let path = line.trim_start()["capture".len()..].trim();
            // What waits on a frame (layout, scrolling) has run.
            drawn(window, cx).await?;
            capture(window, path, cx)
        }
        #[cfg(not(feature = "demo-capture"))]
        (Some("capture-keys"), _) => {
            bail!("capture-keys needs chasm-app built with --features demo-capture")
        }
        #[cfg(feature = "demo-capture")]
        (Some("capture-keys"), [dir, count, every, keys @ ..]) if !keys.is_empty() => {
            let count: usize = count.parse().context("frame count")?;
            let every = Duration::from_millis(every.parse().context("frame interval")?);
            let keys = parse_keys(keys)?;
            drawn(window, cx).await?;
            // No await between the presses and the frames, so no frame is
            // drawn in between that isn't saved. The keys are let go of
            // after the frames, as a person's are: a release draws a dirty
            // window as it is dispatched.
            window.update(cx, |_, window, cx| {
                for key in &keys {
                    window.dispatch_keystroke(key.clone(), cx);
                }
            })?;
            for i in 0..count {
                if i > 0 && !every.is_zero() {
                    cx.background_executor().timer(every).await;
                }
                capture(window, &format!("{dir}/{i:02}.png"), cx)?;
            }
            window.update(cx, |_, window, cx| {
                for key in keys {
                    release(key, window, cx);
                }
            })?;
            Ok(format!("frames={count}"))
        }
        #[cfg(not(feature = "demo-capture"))]
        (Some("capture-click"), _) => {
            bail!("capture-click needs chasm-app built with --features demo-capture")
        }
        #[cfg(feature = "demo-capture")]
        (Some("capture-click"), [dir, count, every, x, y, how @ ..]) => {
            let count: usize = count.parse().context("frame count")?;
            let every = Duration::from_millis(every.parse().context("frame interval")?);
            let at = parse_point(x, y)?;
            let double = match how {
                [] => false,
                ["double"] => true,
                _ => bail!("usage: capture-click DIR N MS X Y [double]"),
            };
            inside(window, at, cx)?;
            window.update(cx, |_, window, cx| {
                let moved = MouseMoveEvent {
                    position: at,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                };
                window.dispatch_event(PlatformInput::MouseMove(moved), cx);
            })?;
            drawn(window, cx).await?;
            // What the pointer reveals has faded in.
            cx.background_executor()
                .timer(chasm_ui::tokens::motion::FADE * 2)
                .await;
            drawn(window, cx).await?;
            /// The frame a double click's second press is in.
            const AGAIN: usize = 6;
            let mut frames = Vec::with_capacity(count);
            for i in 0..count {
                let press = match i {
                    0 => Some((1, true)),
                    1 => Some((1, false)),
                    AGAIN if double => Some((2, true)),
                    i if double && i == AGAIN + 1 => Some((2, false)),
                    _ => None,
                };
                if i > 1 && !every.is_zero() {
                    cx.background_executor().timer(every).await;
                }
                frames.push(window.update(cx, |_, window, cx| {
                    if let Some((click_count, down)) = press {
                        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
                        let event = match down {
                            true => PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position: at,
                                modifiers,
                                click_count,
                                first_mouse: false,
                            }),
                            false => PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position: at,
                                modifiers,
                                click_count,
                            }),
                        };
                        window.dispatch_event(event, cx);
                    }
                    image(window, cx)
                })??);
            }
            for (i, frame) in frames.iter().enumerate() {
                save(frame, &format!("{dir}/{i:02}.png"))?;
            }
            Ok(format!("frames={count}"))
        }
        #[cfg(not(feature = "demo-capture"))]
        (Some("film"), _) => bail!("film needs chasm-app built with --features demo-capture"),
        #[cfg(feature = "demo-capture")]
        (Some("film"), [dir, secs, x, y]) => {
            let lasts = Duration::try_from_secs_f32(secs.parse().context("seconds")?)?;
            let at = parse_point(x, y)?;
            inside(window, at, cx)?;
            film(window, dir, lasts, at, cx).await
        }
        (Some("keys"), keys) if !keys.is_empty() => {
            let keys = parse_keys(keys)?;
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
        (Some("refer"), [_, ..]) => {
            let mut rest = line.trim_start()["refer".len()..].trim();
            let mut references = Vec::new();
            while !rest.is_empty() {
                let (reference, len) =
                    chasm_model::GitReference::parse(rest).context("not a git reference")?;
                references.push(reference);
                rest = rest[len..].trim_start();
            }
            let refer = crate::chat::ReferInChat(references);
            window.update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(refer), cx)
            })?;
            drawn(window, cx).await?;
            Ok(String::new())
        }
        (Some("clipboard"), []) => cx.update(|cx| {
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            Ok(serde_json::to_string(&text)?)
        }),
        (Some("badge"), []) => {
            Ok(cx.update(|cx| chasm_ui::notify::badge_label(cx).unwrap_or_default()))
        }
        (Some("port-menus"), []) => cx.update(|cx| {
            use crate::sidebar::menu::{Pick, process_menu};
            let mut rows = Vec::new();
            if let Some(snapshot) = crate::resources::Latest::get(cx) {
                for job in snapshot.jobs.iter().filter(|j| !j.ports.is_empty()) {
                    // Inspect the menu's destinations without dispatching its actions.
                    for item in
                        process_menu(&snapshot.jobs, job, job.worktree.clone(), None, true, 0)
                    {
                        if !item.enabled {
                            continue;
                        }
                        let (action, text) = match item.action {
                            Some(Pick::Copy(text)) => ("copy", text),
                            Some(Pick::OpenUrl(text)) => ("open", text),
                            _ => continue,
                        };
                        rows.push((job.pid, job.start_us, action, text));
                    }
                }
            }
            Ok(serde_json::to_string(&rows)?)
        }),
        (Some("opened"), []) => Ok(OPENED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .join(" ")),
        (Some("edited"), []) => Ok(EDITED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .join(" ")),
        (Some("revealed"), []) => Ok(REVEALED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .join(" ")),
        (Some("device"), words) => {
            let shell = cx
                .update(|cx| crate::app_window::current(cx))
                .ok_or_else(|| anyhow!("no shell window"))?;
            let at = shell
                .update(cx, |root, window, cx| {
                    let shell = root.shell().clone();
                    shell.update(cx, |shell, cx| shell.drive_device(words, window, cx))
                })?
                .map_err(|why| anyhow!(why))?;
            drawn(window, cx).await?;
            Ok(at)
        }
        (Some("pick"), files) if !files.is_empty() => {
            *PICKED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(files.iter().map(std::path::PathBuf::from).collect());
            Ok(String::new())
        }
        (Some("wait-id"), [id]) => {
            let b = wait_for_target(id, window, cx).await?;
            Ok(format!(
                "x={} y={} width={} height={}",
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height)
            ))
        }
        (Some(verb @ ("move" | "click" | "click-id")), rest) => {
            let (rest, modifiers) = match rest.split_last() {
                Some((&"cmd", rest)) if verb != "click-id" => {
                    (rest, cx.update(|cx| Modifiers::secondary_key(cx)))
                }
                Some((&"shift", rest)) if verb != "click-id" => (rest, Modifiers::shift()),
                Some((&"alt", rest)) if verb != "click-id" => (rest, Modifiers::alt()),
                _ => (rest, Modifiers::default()),
            };
            let mut target = None;
            let (at, button, clicks) = match (verb, rest) {
                ("click-id", [id]) => {
                    let bounds = wait_for_target(id, window, cx).await?;
                    target = Some((*id, bounds));
                    (bounds.center(), Some(MouseButton::Left), 1)
                }
                ("move", [x, y]) => (parse_point(x, y)?, None, 0),
                ("click", [x, y]) => (parse_point(x, y)?, Some(MouseButton::Left), 1),
                ("click", [x, y, "right"]) => (parse_point(x, y)?, Some(MouseButton::Right), 1),
                ("click", [x, y, "middle"]) => (parse_point(x, y)?, Some(MouseButton::Middle), 1),
                ("click", [x, y, "double"]) => (parse_point(x, y)?, Some(MouseButton::Left), 2),
                ("click", [x, y, "triple"]) => (parse_point(x, y)?, Some(MouseButton::Left), 3),
                _ => bail!(
                    "usage: move X Y [cmd|shift|alt], click X Y [right|middle|double|triple] [cmd|shift|alt], or click-id ID"
                ),
            };
            inside(window, at, cx)?;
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
                        click(
                            target,
                            MouseDownEvent {
                                button,
                                position: at,
                                modifiers,
                                click_count,
                                first_mouse: false,
                            },
                            window,
                            cx,
                        )
                    })??;
                    // A second click lands on what the first one left.
                    drawn(window, cx).await?;
                }
            }
            Ok(String::new())
        }
        (Some("drag"), [x, y, x2, y2, how]) if *how == "hold" => {
            let (from, to) = (parse_point(x, y)?, parse_point(x2, y2)?);
            inside(window, from, cx)?;
            inside(window, to, cx)?;
            let modifiers = Modifiers::default();
            let button = MouseButton::Left;
            let moved = |position, pressed_button| {
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button,
                    modifiers,
                })
            };
            window.update(cx, |_, window, cx| {
                window.dispatch_event(moved(from, None), cx);
            })?;
            drawn(window, cx).await?;
            // Past the drag's threshold first, so the moves after it are
            // the drag's.
            let started = from + point(px(0.), px(6.));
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
                window.dispatch_event(moved(started, Some(button)), cx);
            })?;
            drawn(window, cx).await?;
            window.update(cx, |_, window, cx| {
                window.dispatch_event(moved(to, Some(button)), cx);
            })?;
            drawn(window, cx).await?;
            Ok(String::new())
        }
        (Some("press"), [x, y]) => {
            let at = parse_point(x, y)?;
            inside(window, at, cx)?;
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
            drawn(window, cx).await?;
            window.update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: at,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
            })?;
            drawn(window, cx).await?;
            Ok(String::new())
        }
        (Some("release"), [x, y]) => {
            let at = parse_point(x, y)?;
            inside(window, at, cx)?;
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
        (Some("drag"), [x, y, x2, y2]) => {
            let (from, to) = (parse_point(x, y)?, parse_point(x2, y2)?);
            inside(window, from, cx)?;
            inside(window, to, cx)?;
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
            inside(window, at, cx)?;
            paced(window, count, interval, cx, |i, count, window, cx| {
                let touch_phase = match i {
                    // A wheel's, which has no beginning or end.
                    _ if count == 1 => TouchPhase::Moved,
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
                inside(window, at, cx)?;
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
        (Some(command @ ("paste" | "paste-as-text")), [what, ..]) => {
            let rest = line.trim_start()[command.len()..].trim_start();
            let item = match what.strip_prefix("text:") {
                Some(_) => gpui::ClipboardItem::new_string(rest["text:".len()..].to_owned()),
                None => clipboard_file(std::path::Path::new(rest))?,
            };
            cx.update(|cx| {
                cx.set_global(chasm_editor::ClipboardOverride(Some(item)));
            });
            let terminal = window.update(cx, |_, window, cx| {
                crate::app_window::key_contexts(window, cx)
                    .iter()
                    .any(|ctx| ctx.contains(chasm_terminal_view::KEY_CONTEXT))
            })?;
            let key = match command {
                "paste" if !terminal => Keystroke::parse(chasm_editor::secondary!("v"))?,
                "paste" => Keystroke::parse(chasm_terminal_view::PASTE_KEY)?,
                _ => Keystroke::parse(chasm_editor::secondary!("shift-v"))?,
            };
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
            inside(window, at, cx)?;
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
        (Some("update"), args) => {
            let state = cx.update(|cx| crate::updates::control::run(args, cx))?;
            // What it changed is drawn.
            drawn(window, cx).await?;
            Ok(state)
        }
        (Some("relaunch"), args) => {
            let state = cx.update(|cx| crate::relaunch::control(args, cx))?;
            drawn(window, cx).await?;
            Ok(state)
        }
        (Some("mark"), text) if !text.is_empty() => {
            eprintln!("chasm-app: mark {}", text.join(" "));
            Ok(String::new())
        }
        (Some("info"), []) => info(window, cx),
        _ => bail!(
            "unknown request {line:?}; one of: frame, size WxH, front [WxH] [passthrough] [corner], \
             active, inactive, \
             back, capture PATH (with demo-capture), capture-keys DIR N KEY... (with demo-capture), \
             keys KEY..., badge, move X Y, click X Y [right|double|triple], wait-id ID, click-id ID, \
             scroll X Y DX DY COUNT INTERVAL_MS, type INTERVAL_MS KEY..., \
             moves INTERVAL_MS X Y [X Y]..., paste PATH|text:TEXT, paste-as-text PATH|text:TEXT, drop X Y PATH..., \
             mark TEXT, update ARGS..., relaunch ARGS..., info"
        ),
    }
}

/// Only the hits painted during one explicit draw count. A cached view can
/// otherwise keep a button's old position, or a button that has gone away.
struct Probe {
    id: SharedString,
    hits: Vec<Hitbox>,
}

impl gpui::Global for Probe {}

/// With [`ENV`], draws the named targets in an optimized build too when `1`,
/// for a benchmark that waits for what is on screen (`scripts/bench rewind`).
pub const TARGETS: &str = "CHASM_DEV_TARGETS";

/// Keep the extra elements out of the optimized builds used to time frames.
pub fn targets_enabled() -> bool {
    static TARGETED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    enabled()
        && *TARGETED.get_or_init(|| {
            cfg!(debug_assertions) || std::env::var_os(TARGETS).is_some_and(|v| v == "1")
        })
}

/// Runs `build` only when dev-control targets are enabled.
pub fn when_enabled<T>(build: impl FnOnce() -> T) -> Option<T> {
    targets_enabled().then(build)
}

/// A painted dev-control probe element attached to a control.
pub struct Target(gpui::Canvas<Option<Hitbox>>);

impl gpui::IntoElement for Target {
    type Element = gpui::Canvas<Option<Hitbox>>;

    fn into_element(self) -> Self::Element {
        self.0
    }
}

/// [`target`] for the control named by `id()`, where targets are drawn.
pub fn maybe_target<S: Into<SharedString>>(id: impl FnOnce() -> S) -> Option<Target> {
    when_enabled(|| target(id()))
}

/// An absolute child of the control named by `id`. Its hitbox blocks
/// nothing and sees the same clipping and occluding overlays as the control.
fn target(id: impl Into<SharedString>) -> Target {
    let id = id.into();
    Target(
        gpui::canvas(
            move |bounds, window, cx| {
                cx.try_global::<Probe>()
                    .filter(|probe| probe.id == id)
                    .map(|_| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal))
            },
            |_, hit, _, cx| {
                if let Some(hit) = hit {
                    cx.global_mut::<Probe>().hits.push(hit);
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

fn painted(id: &str, window: &mut Window, cx: &mut App) -> Result<Option<Bounds<Pixels>>> {
    cx.set_global(Probe {
        id: id.to_owned().into(),
        hits: Vec::new(),
    });
    window.refresh();
    window.draw(cx).clear(cx);
    let probe = cx.remove_global::<Probe>();
    let hit = match probe.hits.as_slice() {
        [] => return Ok(None),
        [hit] => hit,
        hits => bail!("ambiguous target {id:?}: {} painted", hits.len()),
    };
    let bounds = hit.bounds;
    let viewport = Bounds::new(Point::default(), window.viewport_size());
    let clip = viewport.intersect(&hit.content_mask.bounds);
    if bounds.is_empty() || bounds.intersect(&clip) != bounds {
        bail!("target {id:?} is empty or clipped");
    }
    if !hit.is_hovered_at(bounds.center(), window) {
        bail!("target {id:?} is covered");
    }
    Ok(Some(bounds))
}

async fn wait_for_target(
    id: &str,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<Bounds<Pixels>> {
    if !targets_enabled() {
        bail!("named targets require a debug build with dev control, or {TARGETS}=1");
    }
    poll_target(id, cx.background_executor().clone(), || {
        window.update(cx, |_, window, cx| {
            if ordered_in(window)? {
                bail!("named targets require a hidden window");
            }
            painted(id, window, cx)
        })?
    })
    .await
}

async fn poll_target(
    id: &str,
    executor: gpui::BackgroundExecutor,
    mut lookup: impl FnMut() -> Result<Option<Bounds<Pixels>>>,
) -> Result<Bounds<Pixels>> {
    // Headless GPUI time stands still during a synchronous draw.
    let deadline = executor.now() + FRAME_TIMEOUT;
    let wall_deadline = Instant::now() + FRAME_TIMEOUT;
    let time_left = || {
        deadline
            .saturating_duration_since(executor.now())
            .min(wall_deadline.saturating_duration_since(Instant::now()))
    };
    while !time_left().is_zero() {
        let target = lookup()?;
        // A synchronous draw can finish after the deadline.
        let remaining = time_left();
        if remaining.is_zero() {
            break;
        }
        if let Some(bounds) = target {
            return Ok(bounds);
        }
        executor.timer(TICK.min(remaining)).await;
    }
    bail!("timed out waiting for target {id:?} to be painted")
}

fn click(
    target: Option<(&str, Bounds<Pixels>)>,
    down: MouseDownEvent,
    window: &mut Window,
    cx: &mut App,
) -> Result<()> {
    if let Some((id, bounds)) = target
        && painted(id, window, cx)? != Some(bounds)
    {
        bail!("stale target {id:?}: moved or disappeared after hover");
    }
    let up = MouseUpEvent {
        button: down.button,
        position: down.position,
        modifiers: down.modifiers,
        click_count: down.click_count,
    };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
    Ok(())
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
        float(window)?;
        if let Some((w, h)) = content {
            window.resize(size(px(w), px(h)));
        }
        Ok(())
    })??;
    settled(window, content, true, cx).await?;
    if corner {
        // Once resized: a resize keeps the frame it started from.
        window.update(cx, |_, window, _| to_corner(window))??;
        settled(window, content, true, cx).await?;
    }
    info(window, cx)
}

/// Waits until the window is at content size `content` if given, and
/// visible if `visible`, and has drawn a frame since.
async fn settled(
    window: AnyWindowHandle,
    content: Option<(f32, f32)>,
    visible: bool,
    cx: &mut AsyncApp,
) -> Result<()> {
    // AppKit reports the new occlusion and size on later turns.
    let mut waited = Duration::ZERO;
    loop {
        let settled = window.update(cx, |_, window, _| {
            let viewport = window.viewport_size();
            (window.is_visible() || !visible)
                && content.is_none_or(|(w, h)| {
                    (f32::from(viewport.width) - w).abs() < 0.5
                        && (f32::from(viewport.height) - h).abs() < 0.5
                })
        })?;
        if settled {
            return drawn(window, cx).await;
        }
        if waited >= FRAME_TIMEOUT {
            bail!(if visible {
                "the window did not show at the size asked for"
            } else {
                "the window did not take the size asked for"
            });
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
        waited += Duration::from_millis(50);
    }
}

/// The clipboard as copying `path` in an app leaves it: an image's
/// bytes, or the file's text.
fn clipboard_file(path: &std::path::Path) -> Result<gpui::ClipboardItem> {
    if crate::chat::attachments::video::is_video_path(path) {
        return Ok(gpui::ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![path.to_owned()].into(),
            ))],
        });
    }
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

/// Waits until a frame drawn after this call. A window ordered out is
/// asked for its frames until one comes; one on screen draws them while
/// it isn't covered.
async fn drawn(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<()> {
    // Next-frame callbacks run before that frame draws, so the second one
    // runs after the first's frame was drawn.
    for _ in 0..2 {
        let (done, frame) = async_channel::bounded(1);
        let ordered_in = window.update(cx, |_, window, _| -> Result<bool> {
            window.refresh();
            window.on_next_frame(move |_, _| {
                let _ = done.try_send(());
            });
            ordered_in(window)
        })??;
        if ordered_in {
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
            continue;
        }
        let start = Instant::now();
        loop {
            // What the input spawned runs first, as it would before a
            // display link's tick.
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            request_frame(window, cx)?;
            match frame.try_recv() {
                Ok(()) => break,
                Err(async_channel::TryRecvError::Closed) => bail!("the window closed"),
                Err(async_channel::TryRecvError::Empty) => {}
            }
            if start.elapsed() >= FRAME_TIMEOUT {
                bail!("no frame drawn in the hidden window");
            }
            // Past the frame rate cap of a window without the keyboard.
            cx.background_executor()
                .timer(Duration::from_millis(8))
                .await;
        }
    }
    Ok(())
}

/// Draws the window as it stands and saves the frame to `path` as a PNG,
/// at the backing scale, without presenting it.
#[cfg(feature = "demo-capture")]
fn capture(window: AnyWindowHandle, path: &str, cx: &mut AsyncApp) -> Result<String> {
    let image = window.update(cx, |_, window, cx| image(window, cx))??;
    save(&image, path)?;
    Ok(format!("width={} height={}", image.width(), image.height()))
}

/// Clicks at `at` and saves the frames the window draws in what `lasts` from
/// then, at 60 a second or as many as it manages. Each is named by the
/// milliseconds since the click.
#[cfg(feature = "demo-capture")]
async fn film(
    window: AnyWindowHandle,
    dir: &str,
    lasts: Duration,
    at: gpui::Point<gpui::Pixels>,
    cx: &mut AsyncApp,
) -> Result<String> {
    const EVERY: Duration = Duration::from_nanos(1_000_000_000 / 60);
    const HEARS: Duration = Duration::from_millis(2);
    const SAVERS: usize = 4;
    let (frames, taken) = async_channel::bounded::<(u128, image::RgbaImage)>(SAVERS * 8);
    let savers: Vec<_> = (0..SAVERS)
        .map(|_| {
            let (taken, dir) = (taken.clone(), dir.to_owned());
            cx.background_executor().spawn(async move {
                while let Ok((ms, frame)) = taken.recv().await {
                    save(&frame, &format!("{dir}/{ms:05}.png"))?;
                }
                anyhow::Ok(())
            })
        })
        .collect();
    drop(taken);
    let event = |down| match down {
        true => PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        false => PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
        }),
    };
    window.update(cx, |_, window, cx| window.dispatch_event(event(true), cx))?;
    drawn(window, cx).await?;
    window.update(cx, |_, window, cx| window.dispatch_event(event(false), cx))?;
    let began = std::time::Instant::now();
    let mut count = 0;
    while began.elapsed() < lasts {
        let next = std::time::Instant::now() + EVERY;
        let ms = began.elapsed().as_millis();
        let frame = window.update(cx, |_, window, cx| image(window, cx))??;
        // Full only if the savers don't keep up, which costs frames.
        let _ = frames.send((ms, frame)).await;
        count += 1;
        // Even when a frame took longer than it may: what the app hears
        // waits for this thread, and none of it runs before a timer of
        // nothing is up.
        let left = next.saturating_duration_since(std::time::Instant::now());
        cx.background_executor().timer(left.max(HEARS)).await;
    }
    drop(frames);
    for saver in savers {
        saver.await?;
    }
    Ok(format!("frames={count}"))
}

/// The window's next frame.
#[cfg(feature = "demo-capture")]
fn image(window: &mut Window, cx: &mut App) -> Result<image::RgbaImage> {
    window.refresh();
    window.draw(cx).clear(cx);
    window.render_to_image()
}

#[cfg(feature = "demo-capture")]
fn save(image: &image::RgbaImage, path: &str) -> Result<()> {
    image
        .save_with_format(path, image::ImageFormat::Png)
        .with_context(|| format!("write {path}"))
}

fn info(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<String> {
    window.update(cx, |_, window, cx| {
        let frame = platform::screen_frame(window)?;
        let viewport = window.viewport_size();
        Ok(format!(
            "window={} x={} y={} frame={}x{} width={} height={} scale={} visible={} \
             active={} spinners={}",
            frame.number,
            frame.x,
            frame.y,
            frame.width,
            frame.height,
            f32::from(viewport.width),
            f32::from(viewport.height),
            window.scale_factor(),
            frame.visible,
            window.is_window_active(),
            crate::icons::visible_spinners(cx),
        ))
    })?
}

/// Fails unless `at` is inside the window's content.
fn inside(window: AnyWindowHandle, at: Point<gpui::Pixels>, cx: &mut AsyncApp) -> Result<()> {
    window.update(cx, |_, window, _| -> Result<()> {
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
        .map(|k| Keystroke::parse_with_os(k, crate::keymap::KEY_OS).map_err(|e| anyhow!("{e}")))
        .collect()
}

/// Releases `key` once what its press set off has run, as a key let go of
/// after it went down: a view that heard the press and remembered the key
/// as held (an event its subscribers handle later) sees it come up.
fn release(key: Keystroke, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke: key }), cx);
    });
}

/// Runs `send(i, count, ...)` for each i below `count`, at INTERVAL_MS
/// steps from now, and answers how many went out and how late the latest
/// was. Between events the app runs as it would between real ones.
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
        // Simulated timers can fire early while catching up after a draw.
        let mut now = Instant::now();
        while due > now {
            cx.background_executor().timer(due - now).await;
            now = Instant::now();
        }
        max_late = max_late.max(now.saturating_duration_since(due));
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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, div, prelude::*};

    #[derive(Clone, Copy, PartialEq)]
    enum Scene {
        Ready,
        Missing,
        Duplicate,
        Clipped,
        Covered,
        Moved,
    }

    struct Controls {
        scene: Scene,
        presses: usize,
    }

    impl Render for Controls {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let scene = self.scene;
            div()
                .size_full()
                .capture_any_mouse_down(cx.listener(|this, _, _, _| this.presses += 1))
                .child(
                    div()
                        .w(px(if scene == Scene::Clipped { 90. } else { 120. }))
                        .h(px(50.))
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .left(px(if scene == Scene::Moved { 1. } else { 0. }))
                                .w(px(100.))
                                .h(px(40.))
                                .when(scene != Scene::Missing, |d| d.child(target("button")))
                                .when(scene == Scene::Duplicate, |d| d.child(target("button"))),
                        ),
                )
                .when(scene == Scene::Covered, |d| {
                    d.child(div().absolute().inset_0().occlude())
                })
        }
    }

    #[gpui::test]
    async fn rejects_a_target_painted_after_the_deadline(cx: &mut TestAppContext) {
        let executor = cx.executor();
        let result = poll_target("button", executor.clone(), || {
            executor.advance_clock(FRAME_TIMEOUT + TICK);
            Ok(Some(Bounds::new(Point::default(), size(px(100.), px(40.)))))
        })
        .await;
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[gpui::test]
    async fn waits_only_for_missing_targets_and_stops_at_the_deadline(cx: &mut TestAppContext) {
        use futures_lite::future::poll_once;

        let (controls, cx) = cx.add_window_view(|_, _| Controls {
            scene: Scene::Missing,
            presses: 0,
        });
        let executor = cx.executor();
        let mut app = cx.to_async();
        let window = cx.window_handle();
        let mut lookup =
            || window.update(&mut app, |_, window, cx| painted("button", window, cx))?;
        {
            let mut wait = std::pin::pin!(poll_target("button", executor.clone(), &mut lookup));
            assert!(poll_once(&mut wait).await.is_none());
            controls.update(cx, |view, _| view.scene = Scene::Ready);
            executor.advance_clock(TICK);
            assert!(poll_once(&mut wait).await.unwrap().is_ok());
        }
        for (scene, reason) in [
            (Scene::Duplicate, "ambiguous"),
            (Scene::Clipped, "clipped"),
            (Scene::Covered, "covered"),
            (Scene::Missing, "timed out"),
        ] {
            controls.update(cx, |view, _| view.scene = scene);
            let mut wait = std::pin::pin!(poll_target("button", executor.clone(), &mut lookup));
            if scene == Scene::Missing {
                assert!(poll_once(&mut wait).await.is_none());
                let remaining = Duration::from_millis(1);
                executor.advance_clock(FRAME_TIMEOUT - remaining);
                assert!(poll_once(&mut wait).await.is_none());
                executor.advance_clock(remaining);
                controls.update(cx, |view, _| view.scene = Scene::Ready);
            }
            let error = poll_once(&mut wait).await.unwrap().unwrap_err().to_string();
            assert!(
                error.contains(reason) && error.contains("button"),
                "{error}"
            );
        }
    }

    #[gpui::test]
    fn rechecks_the_painted_target_before_pressing(cx: &mut TestAppContext) {
        let (controls, cx) = cx.add_window_view(|_, _| Controls {
            scene: Scene::Ready,
            presses: 0,
        });
        let bounds = cx.update(|window, cx| painted("button", window, cx).unwrap().unwrap());
        let press = |window: &mut Window, cx: &mut App| {
            click(
                Some(("button", bounds)),
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: bounds.center(),
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                },
                window,
                cx,
            )
        };
        // Even a partly clipped button or a one-point move leaves the old
        // center over the button. Neither may receive the press.
        for (scene, reason) in [
            (Scene::Duplicate, "ambiguous"),
            (Scene::Clipped, "clipped"),
            (Scene::Covered, "covered"),
            (Scene::Moved, "stale"),
            (Scene::Missing, "disappeared"),
        ] {
            controls.update(cx, |view, _| view.scene = scene);
            let error = cx.update(press).unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
            assert_eq!(controls.read_with(cx, |view, _| view.presses), 0);
        }
        assert!(cx.update(|window, cx| painted("button", window, cx).unwrap().is_none()));
        controls.update(cx, |view, _| view.scene = Scene::Ready);
        cx.update(press).unwrap();
        assert_eq!(controls.read_with(cx, |view, _| view.presses), 1);
    }
}
