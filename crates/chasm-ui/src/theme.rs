//! The app's dark theme for shared widgets, and the system state around it:
//! the light or dark appearance (for content that follows it, such as the
//! markdown demo), Reduce Motion, and the text zoom.
//!
//! [`Theme`] is a gpui global read at render time, so any window can use it
//! with [`get`] or [`palette`]. Appearance changes call [`sync_window`], which
//! refreshes every window; editors made with [`editor`] restyle themselves.
//! The same goes for the text zoom the user sets with [`set_zoom`].

use std::rc::Rc;

use crate::menu::{MenuItem, menu_panel};
use crate::system;
use editor::{ContextMenuItem, Editor, EditorStyle};
use gpui::{AnyElement, App, AppContext, Entity, Global, Hsla, IntoElement, Window};

/// How much one Zoom In or Zoom Out changes the text size.
pub const ZOOM_STEP: f32 = 0.1;
const MIN_ZOOM: f32 = 0.7;
const MAX_ZOOM: f32 = 2.;

pub struct Theme {
    /// Whether the system appearance is dark. The palette is dark either
    /// way.
    pub dark: bool,
    pub palette: Palette,
    /// The size of the editors', preview's and chat's text relative to the
    /// default.
    pub zoom: f32,
    /// Keeps the accessibility display options observer registered.
    _observer: system::AppearanceObserver,
}

impl Global for Theme {}

pub fn get(cx: &App) -> &Theme {
    cx.global::<Theme>()
}

pub fn palette(cx: &App) -> &Palette {
    &get(cx).palette
}

/// Reads the system appearance and accessibility settings and picks the
/// mono font before opening windows, and starts following accessibility
/// display option changes.
pub fn init(cx: &mut App) {
    cx.set_reduce_motion(system::reduce_motion());
    crate::tokens::font::init(cx);
    let observer = system::observe_appearance(cx);
    cx.set_global(Theme {
        dark: system::system_dark(cx),
        palette: Palette::dark(),
        zoom: 1.,
        _observer: observer,
    });
}

/// Re-reads the system appearance and accessibility display options,
/// refreshing windows if they changed.
#[cfg(target_os = "macos")]
pub fn sync(cx: &mut App) {
    update(system::system_dark(cx), cx);
}

pub fn sync_window(window: &gpui::Window, cx: &mut App) {
    update(system::window_dark(window, cx), cx);
}

fn update(dark: bool, cx: &mut App) {
    cx.set_reduce_motion(system::reduce_motion());
    if get(cx).dark == dark {
        return;
    }
    cx.global_mut::<Theme>().dark = dark;
    cx.refresh_windows();
}

/// Sets the text zoom, limited to the range the layout supports and rounded
/// to a step, and returns what it was set to.
pub fn set_zoom(zoom: f32, cx: &mut App) -> f32 {
    let zoom = (zoom.clamp(MIN_ZOOM, MAX_ZOOM) / ZOOM_STEP).round() * ZOOM_STEP;
    if get(cx).zoom != zoom {
        cx.global_mut::<Theme>().zoom = zoom;
        cx.refresh_windows();
    }
    zoom
}

/// `style` with its text and the space around it scaled by `zoom`.
pub fn zoom_editor(style: EditorStyle, zoom: f32) -> EditorStyle {
    EditorStyle {
        font_size: style.font_size * zoom,
        line_height: style.line_height * zoom,
        padding_x: style.padding_x * zoom,
        padding_top: style.padding_top * zoom,
        padding_bottom: style.padding_bottom * zoom,
        ..style
    }
}

/// An empty editor styled by `style` from the palette and zoomed, restyled
/// whenever the theme or zoom changes.
pub fn editor(style: fn(&Palette) -> EditorStyle, cx: &mut App) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::new("", cx);
        editor.set_style(zoom_editor(style(palette(cx)), get(cx).zoom), cx);
        editor.set_context_menu(Rc::new(context_menu));
        cx.observe_global::<Theme>(move |editor: &mut Editor, cx| {
            let style = zoom_editor(style(palette(cx)), get(cx).zoom);
            editor.set_style(style, cx);
        })
        .detach();
        editor
    })
}

/// The editor's right-click menu, drawn like the app's other menus.
fn context_menu(items: Vec<ContextMenuItem>, _: &mut Window, cx: &mut App) -> AnyElement {
    let (items, actions): (Vec<_>, Vec<_>) = items
        .into_iter()
        .enumerate()
        .map(|(ix, item)| {
            let menu_item = MenuItem {
                label: item.label,
                checked: false,
                enabled: item.enabled,
                action: item.action.is_some().then_some(ix),
                detail: None,
                heading: false,
                icon: None,
                icon_color: None,
                subtitle: None,
            };
            (menu_item, item.action)
        })
        .unzip();
    let actions = Rc::new(actions);
    menu_panel(
        palette(cx),
        &items,
        move |ix, window, cx| {
            window.dispatch_action(Box::new(editor::DismissMenu), cx);
            if let Some(action) = &actions[ix] {
                window.dispatch_action(action.boxed_clone(), cx);
            }
        },
        |window, cx| window.dispatch_action(Box::new(editor::DismissMenu), cx),
    )
    .into_any_element()
}

/// The colours shared widgets paint with, from [`crate::tokens::color`].
#[derive(Clone, Copy)]
pub struct Palette {
    pub text: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub accent: Hsla,
    /// Menus drawn inside the window.
    pub menu: Hsla,
    pub menu_edge: Hsla,
    /// The menu's separators.
    pub menu_line: Hsla,
    /// The row under the pointer or the keyboard.
    pub menu_selected: Hsla,
    /// The menu's outer ring and drop shadow.
    pub menu_shadow: Hsla,
    pub editor_text: Hsla,
    pub editor_code: Hsla,
    pub selection: Hsla,
    pub inactive_selection: Hsla,
    /// Tints text the app changed for the user, fading away.
    pub change_flash: Hsla,
    /// The editor's tint on the change selected in review.
    pub change_mark: Hsla,
    /// The dots in the editor while a continuation is on its way.
    pub ghost_waiting: Hsla,
    /// The editor's tint on text that matches the find bar's.
    pub found: Hsla,
    /// The tint on the match the find bar is at.
    pub found_current: Hsla,
}

impl Palette {
    /// The app's one theme, dark.
    pub fn dark() -> Self {
        use crate::tokens::color::*;
        Self {
            text: text().into(),
            muted: muted().into(),
            faint: faint().into(),
            accent: accent().into(),
            menu: panel2().into(),
            menu_edge: edge().into(),
            menu_line: border().into(),
            menu_selected: sel().into(),
            menu_shadow: shadow().into(),
            editor_text: text().into(),
            editor_code: strong().into(),
            selection: alpha(accent(), 0.35).into(),
            inactive_selection: sel().into(),
            change_flash: alpha(wait(), 0.25).into(),
            change_mark: alpha(accent(), 0.24).into(),
            ghost_waiting: muted().into(),
            found: alpha(wait(), 0.25).into(),
            found_current: alpha(wait(), 0.6).into(),
        }
    }

    /// The draft editor's style: [`EditorStyle::default`]'s metrics with
    /// these colours. Other editors override the metrics.
    pub fn editor_style(&self) -> EditorStyle {
        EditorStyle {
            text: self.editor_text,
            heading: self.text,
            code: self.editor_code,
            link: self.accent,
            muted: self.muted,
            faint: self.faint,
            caret: self.accent,
            selection: self.selection,
            inactive_selection: self.inactive_selection,
            flash: self.change_flash,
            marked: self.change_mark,
            ghost_waiting: self.ghost_waiting,
            tracked: self.change_mark.opacity(0.5),
            found: self.found,
            found_current: self.found_current,
            ..EditorStyle::default()
        }
    }
}
