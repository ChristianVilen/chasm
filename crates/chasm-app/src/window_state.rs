//! Where the shell window was on screen: its bounds, whether it was
//! maximized or full screen, and on which display. Kept in [`FILE`] in the
//! channel's data directory rather than with the daemon's workspace data,
//! as it belongs to this machine and its displays.
//!
//! [`init`] reads it, [`placement`] says where to open a shell window, and
//! [`track`] follows a window, writing a change once moves and resizes
//! settle and any unwritten change when the app quits. Wayland doesn't let
//! a client place its window, so there only the size and state come back.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, Context, DisplayId, Entity, Global, Pixels, Size, Subscription,
    Task, Window, WindowBounds, point, px, size,
};
use serde_json::{Value, json};

/// The file, in the channel's data directory.
pub const FILE: &str = "window.json";

/// A new window's size when nothing was saved or it can't come back.
pub const DEFAULT_SIZE: Size<Pixels> = size(px(1100.), px(720.));

/// The smallest window that still fits the sidebar beside a pane with its
/// tabs and composer.
pub const MIN_SIZE: Size<Pixels> = size(px(720.), px(440.));

/// How long moves and resizes must pause before the bounds are written.
const SETTLE: Duration = Duration::from_millis(500);

/// How much of a window must be on its display to stay where it was: a
/// strip of its title bar wide enough to drag it by.
const MIN_VISIBLE: Size<Pixels> = size(px(120.), px(32.));

/// A window's bounds and the display it was on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Saved {
    pub bounds: WindowBounds,
    /// The display's stable id ([`gpui::PlatformDisplay::uuid`]), if the
    /// platform named it.
    pub display: Option<uuid_str::Uuid>,
}

/// Display ids stored as their text, without a dependency on `uuid`.
mod uuid_str {
    /// A display's UUID as 16 bytes.
    pub type Uuid = [u8; 16];

    pub fn parse(text: &str) -> Option<Uuid> {
        let hex: String = text.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 {
            return None;
        }
        let mut out = [0u8; 16];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(out)
    }

    pub fn format(id: &Uuid) -> String {
        id.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl Saved {
    fn parse(text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let num = |key: &str| {
            v.get(key)?
                .as_f64()
                .filter(|n| n.is_finite())
                .map(|n| px(n as f32))
        };
        let rect = Bounds::new(
            point(num("x")?, num("y")?),
            size(num("width")?, num("height")?),
        );
        if rect.size.width <= px(0.) || rect.size.height <= px(0.) {
            return None;
        }
        let bounds = match v.get("state").and_then(Value::as_str)? {
            "windowed" => WindowBounds::Windowed(rect),
            "maximized" => WindowBounds::Maximized(rect),
            "fullscreen" => WindowBounds::Fullscreen(rect),
            _ => return None,
        };
        let display = v
            .get("display")
            .and_then(Value::as_str)
            .and_then(uuid_str::parse);
        Some(Self { bounds, display })
    }

    fn to_json(self) -> String {
        let (state, rect) = match self.bounds {
            WindowBounds::Windowed(b) => ("windowed", b),
            WindowBounds::Maximized(b) => ("maximized", b),
            WindowBounds::Fullscreen(b) => ("fullscreen", b),
        };
        let mut v = json!({
            "state": state,
            "x": f32::from(rect.origin.x),
            "y": f32::from(rect.origin.y),
            "width": f32::from(rect.size.width),
            "height": f32::from(rect.size.height),
        });
        if let Some(id) = &self.display {
            v["display"] = json!(uuid_str::format(id));
        }
        format!("{v:#}\n")
    }
}

/// A connected display as [`place`] sees it.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub id: DisplayId,
    pub uuid: Option<uuid_str::Uuid>,
    /// Its area in the coordinates window bounds are given in.
    pub frame: Bounds<Pixels>,
}

/// Where to open a window: its bounds and the display they are on, `None`
/// for the main one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub bounds: WindowBounds,
    pub display: Option<DisplayId>,
}

/// Where `saved` puts a window among `screens`, the first of them the main
/// one: on its display if that is connected, with a title bar strip on it,
/// no larger than the display and no smaller than [`MIN_SIZE`]. A window
/// whose display is gone, or that would be off its display, is centred
/// on the one it lands on. `None` when nothing was saved.
pub fn place(saved: Option<&Saved>, screens: &[Screen]) -> Option<Placement> {
    let saved = saved?;
    let found = saved
        .display
        .and_then(|id| screens.iter().find(|s| s.uuid == Some(id)));
    let display_gone = saved.display.is_some() && found.is_none();
    let screen = found.or_else(|| screens.first());
    let rect = saved.bounds.get_bounds();
    let mut sized = Bounds::new(rect.origin, rect.size.max(&MIN_SIZE));
    if let Some(screen) = screen {
        sized.size = sized.size.min(&screen.frame.size);
        let on = sized.intersect(&screen.frame).size;
        if display_gone || on.width < MIN_VISIBLE.width || on.height < MIN_VISIBLE.height {
            sized = Bounds::centered_at(screen.frame.center(), sized.size);
        }
    }
    let bounds = match saved.bounds {
        WindowBounds::Windowed(_) => WindowBounds::Windowed(sized),
        WindowBounds::Maximized(_) => WindowBounds::Maximized(sized),
        WindowBounds::Fullscreen(_) => WindowBounds::Fullscreen(sized),
    };
    Some(Placement {
        bounds,
        display: found.map(|s| s.id),
    })
}

/// The connected displays, the main one first, with their frames in the
/// coordinates the platform gives window bounds in: macOS measures a
/// window from its display's top left, the others from the desktop's.
fn screens(cx: &App) -> Vec<Screen> {
    let primary = cx.primary_display().map(|d| d.id());
    let mut screens: Vec<Screen> = cx
        .displays()
        .into_iter()
        .map(|d| {
            let frame = d.bounds();
            Screen {
                id: d.id(),
                uuid: d.uuid().ok().map(|u| *u.as_bytes()),
                frame: if cfg!(target_os = "macos") {
                    Bounds::new(point(px(0.), px(0.)), frame.size)
                } else {
                    frame
                },
            }
        })
        .collect();
    screens.sort_by_key(|s| Some(s.id) != primary);
    screens
}

/// What was last saved, or seen of a tracked window, and the writes.
pub struct WindowState {
    path: PathBuf,
    /// The latest bounds, written or not.
    latest: Option<Saved>,
    /// What [`FILE`] holds.
    written: Option<Saved>,
    /// Writes `latest` once moves and resizes settle.
    pending: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

struct GlobalWindowState(Entity<WindowState>);

impl Global for GlobalWindowState {}

/// Reads what was saved in `data_dir`.
pub fn init(data_dir: &Path, cx: &mut App) {
    let path = data_dir.join(FILE);
    let saved = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| Saved::parse(&t));
    let state = cx.new(|cx| WindowState {
        path,
        latest: saved,
        written: saved,
        pending: None,
        _subscriptions: vec![cx.on_app_quit(
            |this: &mut WindowState, _: &mut Context<WindowState>| {
                this.flush();
                async {}
            },
        )],
    });
    cx.set_global(GlobalWindowState(state));
}

/// Where a shell window opens: where the last one was, kept on a connected
/// display, or centred on the main display at [`DEFAULT_SIZE`].
pub fn placement(cx: &App) -> Placement {
    let saved = cx
        .try_global::<GlobalWindowState>()
        .and_then(|g| g.0.read(cx).latest);
    place(saved.as_ref(), &screens(cx)).unwrap_or_else(|| Placement {
        bounds: WindowBounds::Windowed(Bounds::centered(None, DEFAULT_SIZE, cx)),
        display: None,
    })
}

/// Follows `window`'s bounds from now on, to save them.
pub fn track(window: &mut Window, cx: &mut App) {
    let Some(state) = cx.try_global::<GlobalWindowState>().map(|g| g.0.clone()) else {
        return;
    };
    state.update(cx, |this, cx| {
        let sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.latest = Some(Saved {
                // With the margin of a frame the window draws itself, as
                // a window opened at these bounds includes it.
                bounds: window.window_bounds(),
                display: (window.display(cx))
                    .and_then(|d| d.uuid().ok())
                    .map(|u| *u.as_bytes()),
            });
            this.pending = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SETTLE).await;
                let _ = this.update(cx, |this, _| this.flush());
            }));
        });
        this._subscriptions.push(sub);
    });
}

/// Writes what isn't written yet now, as before the app restarts itself.
pub fn flush(cx: &mut App) {
    if let Some(g) = cx.try_global::<GlobalWindowState>() {
        g.0.clone().update(cx, |this, _| this.flush());
    }
}

impl WindowState {
    fn flush(&mut self) {
        self.pending = None;
        let Some(latest) = self.latest else { return };
        if self.written == Some(latest) {
            return;
        }
        let Some(dir) = self.path.parent() else {
            return;
        };
        let name = FILE;
        match chasm_run::session_dir::write_atomic(dir, name, latest.to_json().as_bytes()) {
            Ok(()) => self.written = Some(latest),
            Err(err) => eprintln!("chasm-app: save {}: {err}", self.path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    const MAIN: [u8; 16] = [1; 16];
    const SIDE: [u8; 16] = [2; 16];

    fn screens() -> Vec<Screen> {
        vec![
            Screen {
                id: DisplayId::new(1),
                uuid: Some(MAIN),
                frame: rect(0., 0., 1512., 982.),
            },
            Screen {
                id: DisplayId::new(2),
                uuid: Some(SIDE),
                frame: rect(1512., 0., 2560., 1440.),
            },
        ]
    }

    fn saved(bounds: WindowBounds, display: Option<[u8; 16]>) -> Saved {
        Saved { bounds, display }
    }

    #[test]
    fn saved_bounds_round_trip_through_the_file() {
        for bounds in [
            WindowBounds::Windowed(rect(10., 20.5, 900., 600.)),
            WindowBounds::Maximized(rect(-300., 40., 1200., 800.)),
            WindowBounds::Fullscreen(rect(0., 0., 1100., 720.)),
        ] {
            for display in [None, Some(SIDE)] {
                let s = saved(bounds, display);
                assert_eq!(Saved::parse(&s.to_json()), Some(s));
            }
        }
    }

    #[test]
    fn a_damaged_file_restores_nothing() {
        for text in [
            "",
            "[]",
            r#"{"state":"windowed","x":0,"y":0,"width":900}"#,
            r#"{"state":"tiled","x":0,"y":0,"width":900,"height":600}"#,
            r#"{"state":"windowed","x":0,"y":0,"width":0,"height":600}"#,
        ] {
            assert_eq!(Saved::parse(text), None, "{text}");
        }
        // An unreadable display is just forgotten.
        let s = Saved::parse(
            r#"{"state":"windowed","x":1,"y":2,"width":900,"height":600,"display":"zz"}"#,
        );
        assert_eq!(s.map(|s| s.display), Some(None));
    }

    #[test]
    fn a_window_comes_back_where_it_was_on_its_display() {
        let s = saved(
            WindowBounds::Maximized(rect(1600., 100., 1400., 900.)),
            Some(SIDE),
        );
        assert_eq!(
            place(Some(&s), &screens()),
            Some(Placement {
                bounds: WindowBounds::Maximized(rect(1600., 100., 1400., 900.)),
                display: Some(DisplayId::new(2)),
            })
        );
    }

    #[test]
    fn a_window_whose_display_is_gone_is_centred_on_the_main_one() {
        let s = saved(
            WindowBounds::Windowed(rect(1600., 100., 1400., 900.)),
            Some([9; 16]),
        );
        let p = place(Some(&s), &screens()).unwrap();
        assert_eq!(p.display, None);
        assert_eq!(
            p.bounds,
            WindowBounds::Windowed(rect(56., 41., 1400., 900.))
        );
    }

    #[test]
    fn a_window_too_big_for_its_display_shrinks_to_it() {
        let s = saved(
            WindowBounds::Fullscreen(rect(0., 0., 2560., 1440.)),
            Some(MAIN),
        );
        let p = place(Some(&s), &screens()).unwrap();
        assert_eq!(
            p.bounds,
            WindowBounds::Fullscreen(rect(0., 0., 1512., 982.))
        );
    }

    #[test]
    fn a_window_mostly_off_its_display_is_brought_back() {
        // Only 20 points of it are left on the right edge.
        let s = saved(
            WindowBounds::Windowed(rect(1492., 100., 900., 600.)),
            Some(MAIN),
        );
        let p = place(Some(&s), &screens()).unwrap();
        assert_eq!(
            p.bounds,
            WindowBounds::Windowed(rect(306., 191., 900., 600.))
        );
        // Most of one is off, but its title bar can still be dragged.
        let s = saved(
            WindowBounds::Windowed(rect(1300., 900., 900., 600.)),
            Some(MAIN),
        );
        assert_eq!(place(Some(&s), &screens()).unwrap().bounds, s.bounds);
    }

    #[test]
    fn a_window_never_comes_back_smaller_than_the_minimum() {
        let s = saved(WindowBounds::Windowed(rect(50., 60., 300., 200.)), None);
        let p = place(Some(&s), &screens()).unwrap();
        assert_eq!(
            p.bounds,
            WindowBounds::Windowed(Bounds::new(point(px(50.), px(60.)), MIN_SIZE))
        );
        // A platform that names no display keeps the position.
        assert_eq!(p.display, None);
    }

    struct Blank;

    impl gpui::Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            gpui::Empty
        }
    }

    #[gpui::test]
    fn a_tracked_window_saves_its_bounds_once_they_settle(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let read = || Saved::parse(&std::fs::read_to_string(&file).ok()?);
        cx.update(|cx| init(dir.path(), cx));
        let window = cx.add_window(|window, cx| {
            track(window, cx);
            Blank
        });
        let resize = |w: f32, h: f32, cx: &mut gpui::TestAppContext| {
            cx.simulate_window_resize(window.into(), size(px(w), px(h)));
            cx.run_until_parked();
        };
        let size_of = |s: Saved| s.bounds.get_bounds().size;

        resize(900., 600., cx);
        cx.executor().advance_clock(SETTLE / 2);
        resize(880., 590., cx);
        cx.executor().advance_clock(SETTLE / 2);
        cx.run_until_parked();
        assert_eq!(read(), None, "written before the resizes settled");
        cx.executor().advance_clock(SETTLE);
        cx.run_until_parked();
        assert_eq!(read().map(size_of), Some(size(px(880.), px(590.))));

        // A restart writes what hasn't settled yet.
        resize(1000., 700., cx);
        cx.update(flush);
        assert_eq!(read().map(size_of), Some(size(px(1000.), px(700.))));

        // The next launch opens it there.
        cx.update(|cx| init(dir.path(), cx));
        let place = cx.update(|cx| placement(cx));
        assert_eq!(place.bounds.get_bounds().size, size(px(1000.), px(700.)));
    }

    #[test]
    fn nothing_saved_leaves_the_default() {
        assert_eq!(place(None, &screens()), None);
    }
}
