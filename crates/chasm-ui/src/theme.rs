//! The app's dark theme for shared widgets, and the system state around it:
//! the light or dark appearance (for content that follows it, such as the
//! markdown demo), Reduce Motion, and the text zoom.
//!
//! [`Theme`] is a gpui global read at render time, so any window can use it
//! with [`get`] or [`palette`]. Appearance changes call [`sync_window`], which
//! refreshes every window; editors made with [`editor`] restyle themselves.
//! The same goes for the text zoom set with [`set_zoom`].

use std::rc::Rc;

use crate::menu::{MenuItem, menu_panel};
use crate::system;
use editor::{ContextMenuItem, Editor, EditorStyle};
use gpui::{AnyElement, App, Context, Global, Hsla, IntoElement, Window};

pub struct Theme {
    /// Whether the system appearance is dark. The palette is dark either
    /// way.
    pub dark: bool,
    pub palette: Palette,
    /// The size of the UI's text relative to the design's: windows set
    /// their rem from it ([`rem`]), and editors made or styled here, and
    /// the chat's markdown, scale with it. Terminals don't: they have
    /// [`Theme::terminal_offset`].
    pub zoom: f32,
    /// Points added to the terminal font's size, moved apart from the
    /// text zoom.
    pub terminal_offset: f32,
    /// The config's terminal font, its size before the offset. Its first
    /// family is also content's mono family
    /// ([`crate::tokens::font::code_mono`]).
    pub terminal_font: chasm_config::TerminalFont,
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

/// Whether motion is reduced: as the system asks, or while a demo holds
/// the clock still, so its screenshots come out the same.
fn reduce_motion() -> bool {
    chasm_core::clock::frozen() || system::reduce_motion()
}

/// Applies [`reduce_motion`] to GPUI and the hover fades.
fn apply_reduce_motion(cx: &mut App) {
    let reduced = reduce_motion();
    cx.set_reduce_motion(reduced);
    crate::fade::set_reduced(reduced);
}

/// Reads the system appearance and accessibility settings and picks the
/// mono font before opening windows, and starts following accessibility
/// display option changes.
pub fn init(cx: &mut App) {
    apply_reduce_motion(cx);
    crate::tokens::font::init(cx);
    crate::tokens::font::set_code_mono(None);
    let observer = system::observe_appearance(cx);
    cx.set_global(Theme {
        dark: system::system_dark(cx),
        palette: Palette::dark(),
        zoom: 1.,
        terminal_offset: 0.,
        terminal_font: chasm_config::TerminalFont::default(),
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
    apply_reduce_motion(cx);
    if get(cx).dark == dark {
        return;
    }
    cx.global_mut::<Theme>().dark = dark;
    cx.refresh_windows();
}

/// Sets the text zoom and redraws every window at it; nothing before
/// [`init`].
pub fn set_zoom(zoom: f32, cx: &mut App) {
    if cx.has_global::<Theme>() && get(cx).zoom != zoom {
        cx.global_mut::<Theme>().zoom = zoom;
        cx.refresh_windows();
    }
}

/// Sets the points terminals' text is larger than the config's size and
/// redraws every window at it; nothing before [`init`].
pub fn set_terminal_offset(offset: f32, cx: &mut App) {
    if cx.has_global::<Theme>() && get(cx).terminal_offset != offset {
        cx.global_mut::<Theme>().terminal_offset = offset;
        cx.refresh_windows();
    }
}

/// Points terminals' text is larger than the config's size; 0 before
/// [`init`].
pub fn terminal_offset(cx: &App) -> f32 {
    cx.try_global::<Theme>().map_or(0., |t| t.terminal_offset)
}

/// Sets the terminal font, and its first family as content's mono family, and
/// redraws every window with them; nothing before [`init`].
pub fn set_terminal_font(font: chasm_config::TerminalFont, cx: &mut App) {
    if !cx.has_global::<Theme>() || get(cx).terminal_font == font {
        return;
    }
    let family = font.family.first().map(|f| f.clone().into());
    crate::tokens::font::set_code_mono(family);
    cx.global_mut::<Theme>().terminal_font = font;
    cx.refresh_windows();
}

/// The config's terminal font, its size before the offset; the default
/// before [`init`].
pub fn terminal_font(cx: &App) -> chasm_config::TerminalFont {
    cx.try_global::<Theme>()
        .map(|t| t.terminal_font.clone())
        .unwrap_or_default()
}

/// The text zoom; 1 before [`init`].
pub fn zoom(cx: &App) -> f32 {
    cx.try_global::<Theme>().map_or(1., |t| t.zoom)
}

/// The window's rem at the text zoom: a window's root sets it before
/// drawing, so the design tokens, in rems, scale with the text.
pub fn rem(cx: &App) -> gpui::Pixels {
    crate::tokens::REM * zoom(cx)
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

/// A text field holding `text`: an editor styled by `style`, its sizes
/// at the design's text size, zoomed, and again whenever the theme or
/// zoom changes, with the app's right-click menu.
pub fn editor(
    text: &str,
    style: impl Fn(&App) -> EditorStyle + 'static,
    cx: &mut Context<Editor>,
) -> Editor {
    let mut editor = Editor::new(text, cx);
    editor.set_style(zoom_editor(style(cx), zoom(cx)), cx);
    cx.observe_global::<Theme>(move |editor: &mut Editor, cx| {
        editor.set_style(zoom_editor(style(cx), zoom(cx)), cx);
    })
    .detach();
    editor.set_context_menu(Rc::new(context_menu));
    editor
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
                danger: false,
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
    /// What undoes work or ends a process.
    pub fail: Hsla,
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
    pub selection: Hsla,
    pub inactive_selection: Hsla,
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
            fail: fail().into(),
            menu: panel2().into(),
            menu_edge: edge().into(),
            menu_line: border().into(),
            menu_selected: sel().into(),
            menu_shadow: shadow().into(),
            editor_text: text().into(),
            selection: alpha(accent(), 0.35).into(),
            inactive_selection: sel().into(),
            found: alpha(wait(), 0.25).into(),
            found_current: alpha(wait(), 0.6).into(),
        }
    }

    /// The draft editor's style: [`EditorStyle::default`]'s metrics with
    /// these colours. Other editors override the metrics.
    pub fn editor_style(&self) -> EditorStyle {
        EditorStyle {
            text: self.editor_text,
            faint: self.faint,
            caret: self.accent,
            selection: self.selection,
            inactive_selection: self.inactive_selection,
            found: self.found,
            found_current: self.found_current,
            ..EditorStyle::default()
        }
    }

    /// The style of an editor that is a text field: one row of `ty`, no
    /// padding, in the palette's colours.
    pub fn inline_editor_style(&self, ty: crate::tokens::ty::Type) -> EditorStyle {
        EditorStyle {
            font: gpui::font(editor::platform::ui_font()),
            font_size: ty.design_size(),
            line_height: ty.design_line(),
            padding_x: gpui::px(0.),
            padding_top: gpui::px(0.),
            padding_bottom: gpui::px(0.),
            grow_rows: Some((1, 1)),
            ..self.editor_style()
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Focusable, Modifiers, MouseButton, Render, point, prelude::*, px};

    use super::*;

    struct Field(Entity<Editor>);

    impl Render for Field {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn a_text_field_opens_its_menu_on_a_right_click(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init(cx);
            editor::init(cx);
            crate::menu::init(cx);
        });
        let (field, cx) = cx.add_window_view(|_, cx| {
            Field(cx.new(|cx| super::editor("some text", |cx| palette(cx).editor_style(), cx)))
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none());
        let at = point(px(40.), px(30.));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_some(), "no menu");
        // The menu takes focus within the field's, so what watches for
        // focus leaving the field sees none leave.
        cx.update(|window, cx| {
            let field = field.read(cx).0.read(cx).focus_handle(cx);
            assert!(!field.is_focused(window) && field.contains_focused(window, cx));
        });
        // Cut, Copy, Paste, a separator, then Select All.
        let select_all = cx.debug_bounds("menu-item-4").unwrap().center();
        cx.simulate_click(select_all, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none(), "the menu stayed");
        let editor = field.read_with(cx, |f, _| f.0.clone());
        editor.read_with(cx, |e, _| assert_eq!(e.selected_range(), 0..9));
        let focused = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| editor.read(cx).focus_handle(cx).is_focused(window))
        };
        assert!(focused(cx), "focus didn't come back");
        // A click on Cut, disabled without a selection, closes the menu too.
        editor.update(cx, |e, cx| e.select_range(0..0, cx));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        let cut = cx.debug_bounds("menu-item-0").unwrap().center();
        cx.simulate_click(cut, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("menu-panel").is_none(), "the menu stayed");
        assert!(focused(cx), "focus didn't come back");
    }
}
