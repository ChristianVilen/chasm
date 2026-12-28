//! What views ask of dev control ([`ENV`]): whether it is on, the targets it
//! clicks by name, and the record of what the app would have opened in other
//! apps. The app's own `dev_control` serves the socket.

use anyhow::{Result, bail};
use gpui::{App, Bounds, Hitbox, Pixels, Point, SharedString, Styled as _, Window};

/// Starts the control socket when set to `1`.
pub const ENV: &str = "CHASM_DEV_CONTROL";
/// With [`ENV`], lifts GPUI's frame rate cap for inactive windows when
/// `1`, so a controlled window draws at the display's rate like the active
/// window a user types into.
pub const UNTHROTTLED: &str = "CHASM_DEV_UNTHROTTLED";

pub fn unthrottled() -> bool {
    enabled() && std::env::var_os(UNTHROTTLED).is_some_and(|v| v == "1")
}

/// URLs [`crate::desktop::open_url`] was asked to open.
static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Notes that `url` would be opened, for `opened` to tell.
pub fn note_opened(url: &str) {
    eprintln!("chasm-app: open url {url}");
    OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(url.to_owned());
}

/// The URLs [`note_opened`] was told of, oldest first.
pub fn opened() -> Vec<String> {
    OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Paths [`crate::desktop::reveal`] was asked to show.
static REVEALED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Notes that `path` would be revealed, for `revealed` to tell.
pub fn note_revealed(path: &std::path::Path) {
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

/// The paths [`note_revealed`] was told of, oldest first.
pub fn revealed() -> Vec<String> {
    REVEALED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// The files [`edited`] was told of, oldest first.
pub fn edited_files() -> Vec<String> {
    EDITED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Queues `files` as the next file dialog's answer.
pub fn pick(files: Vec<std::path::PathBuf>) {
    *PICKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(files);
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
pub fn target(id: impl Into<SharedString>) -> Target {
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

/// Where the target named `id` is painted, after drawing `window` once more;
/// `None` if it isn't. One that is ambiguous, clipped or covered is an error.
pub fn painted(id: &str, window: &mut Window, cx: &mut App) -> Result<Option<Bounds<Pixels>>> {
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
