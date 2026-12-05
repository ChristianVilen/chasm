//! [`TerminalView`]: an entity holding a terminal's screen and painting it.

use std::sync::Arc;

use chasm_client::terminal::{Damage, Updates, Viewer};
use chasm_shim_protocol::{Frame, OutOfSync, Screen};
use gpui::{
    Bounds, Context, FocusHandle, Focusable, Font, FontFallbacks, FontFeatures, FontStyle,
    FontWeight, Hsla, InteractiveElement, IntoElement, LineLayout, ParentElement, Pixels, Render,
    SharedString, Styled, TextRun, Window, div, px,
};

use crate::element::{TerminalElement, font_metrics};
use crate::geometry::CellGeometry;
use crate::grid::Grid;
use crate::theme::TerminalTheme;

/// The font a terminal paints with.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalFont {
    /// A monospaced family; its `m` sets the cell width.
    pub family: SharedString,
    /// Families tried, in order, for characters `family` lacks, before the
    /// system's own fallback.
    pub fallbacks: Vec<String>,
    pub size: Pixels,
    /// Line height as a multiple of `size`; never less than the font's
    /// ascent plus descent.
    pub line_height: f32,
}

impl Default for TerminalFont {
    fn default() -> Self {
        Self {
            family: editor::platform::MONO.into(),
            fallbacks: Vec::new(),
            size: px(13.),
            line_height: 1.2,
        }
    }
}

impl TerminalFont {
    /// The font for a grapheme's style.
    pub fn font(&self, bold: bool, italic: bool) -> Font {
        Font {
            family: self.family.clone(),
            features: FontFeatures::disable_ligatures(),
            fallbacks: (!self.fallbacks.is_empty())
                .then(|| FontFallbacks::from_fonts(self.fallbacks.clone())),
            weight: if bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        }
    }
}

/// A shaped grapheme.
#[derive(Clone)]
pub(crate) struct Shaped {
    pub layout: Arc<LineLayout>,
    /// Drawn by a fallback font, as an emoji or from the private use
    /// area, so it may not fit its cells.
    pub foreign: bool,
}

/// A terminal's screen, painted on a fixed cell grid.
pub struct TerminalView {
    /// `None` until the first screen arrives: only the background paints.
    screen: Option<Screen>,
    theme: TerminalTheme,
    font: TerminalFont,
    focus_handle: FocusHandle,
    pub(crate) grid: Grid<Shaped>,
    /// The font `grid`'s shapes were made with.
    shaped_with: Option<TerminalFont>,
    geometry: Option<CellGeometry>,
}

impl TerminalView {
    pub fn new(screen: Screen, cx: &mut Context<Self>) -> Self {
        let mut view = Self::empty(cx);
        view.screen = Some(screen);
        view
    }

    /// A view with no screen yet.
    pub fn empty(cx: &mut Context<Self>) -> Self {
        Self {
            screen: None,
            theme: TerminalTheme::default(),
            font: TerminalFont::default(),
            focus_handle: cx.focus_handle(),
            grid: Grid::default(),
            shaped_with: None,
            geometry: None,
        }
    }

    pub fn screen(&self) -> Option<&Screen> {
        self.screen.as_ref()
    }

    pub fn set_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.screen = Some(screen);
        self.grid.mark_all();
        cx.notify();
    }

    /// Applies a frame from the shim; on [`OutOfSync`] the screen is
    /// unchanged and the caller asks for a full frame.
    pub fn apply_frame(&mut self, frame: &Frame, cx: &mut Context<Self>) -> Result<(), OutOfSync> {
        match &mut self.screen {
            Some(screen) if !frame.full => {
                screen.apply(frame)?;
                self.grid
                    .mark_rows(frame.rows.iter().map(|(i, _)| usize::from(*i)));
            }
            _ => {
                self.screen = Some(Screen::from_full(frame).ok_or(OutOfSync)?);
                self.grid.mark_all();
            }
        }
        cx.notify();
        Ok(())
    }

    /// Takes the viewer's updates, bringing the screen up to date with
    /// only the rows that changed. The view's screen must come from this
    /// viewer alone.
    pub fn take_updates(&mut self, viewer: &Viewer, cx: &mut Context<Self>) -> Updates {
        let updates = viewer.take_updates_into(&mut self.screen);
        match &updates.damage {
            Damage::None => {}
            Damage::Rows(rows) => self.grid.mark_rows(rows.iter().map(|r| usize::from(*r))),
            Damage::All => self.grid.mark_all(),
        }
        if updates.screen_changed {
            cx.notify();
        }
        updates
    }

    pub fn theme(&self) -> &TerminalTheme {
        &self.theme
    }

    /// The theme with the default colours the program changed.
    pub fn effective_theme(&self) -> TerminalTheme {
        let colors = self
            .screen
            .as_ref()
            .map(|s| s.default_colors)
            .unwrap_or_default();
        let mut theme = self.theme.clone();
        theme.foreground = colors.fg.unwrap_or(theme.foreground);
        theme.background = colors.bg.unwrap_or(theme.background);
        theme.cursor = colors.cursor.unwrap_or(theme.cursor);
        theme
    }

    pub fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn font(&self) -> &TerminalFont {
        &self.font
    }

    pub fn set_font(&mut self, font: TerminalFont, cx: &mut Context<Self>) {
        self.font = font;
        cx.notify();
    }

    /// Measures the grid for `bounds` and prepares the rows that changed.
    pub(crate) fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) -> CellGeometry {
        let geometry = CellGeometry::new(
            font_metrics(&self.font, window),
            bounds,
            window.scale_factor(),
        );
        self.geometry = Some(geometry);
        if self.shaped_with.as_ref() != Some(&self.font) {
            self.grid.clear();
            self.shaped_with = Some(self.font.clone());
        }
        let Some(screen) = &self.screen else {
            return geometry;
        };
        let text_system = window.text_system();
        let font = &self.font;
        let theme = self.effective_theme();
        self.grid.sync(screen, &theme, |key| {
            let style = font.font(key.bold, key.italic);
            let primary = text_system.resolve_font(&style);
            let run = TextRun {
                len: key.text.len(),
                font: style,
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let layout = text_system.layout_line(&key.text, font.size, &[run], None);
            // Private-use icons (Nerd Fonts) may overhang even in the
            // primary font.
            let foreign = key.text.chars().any(is_private_use)
                || layout
                    .runs
                    .iter()
                    .any(|r| r.font_id != primary || r.glyphs.iter().any(|g| g.is_emoji));
            Shaped { layout, foreign }
        });
        geometry
    }

    /// Where the cells were last painted, for sizing the terminal to the
    /// view and hit-testing. `None` before the first paint.
    pub fn geometry(&self) -> Option<CellGeometry> {
        self.geometry
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window) && window.is_window_active();
        div()
            .track_focus(&self.focus_handle)
            .size_full()
            .child(TerminalElement::new(cx.entity(), focused))
    }
}

fn is_private_use(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFF}')
}
