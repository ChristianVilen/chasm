//! [`TerminalView`]: an entity holding a terminal's screen and painting it.

use std::sync::Arc;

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

/// A terminal's screen, painted on a fixed cell grid.
pub struct TerminalView {
    screen: Screen,
    theme: TerminalTheme,
    font: TerminalFont,
    focus_handle: FocusHandle,
    pub(crate) grid: Grid<Arc<LineLayout>>,
    /// The font `grid`'s shapes were made with.
    shaped_with: Option<TerminalFont>,
    geometry: Option<CellGeometry>,
}

impl TerminalView {
    pub fn new(screen: Screen, cx: &mut Context<Self>) -> Self {
        Self {
            screen,
            theme: TerminalTheme::default(),
            font: TerminalFont::default(),
            focus_handle: cx.focus_handle(),
            grid: Grid::default(),
            shaped_with: None,
            geometry: None,
        }
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    pub fn set_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.screen = screen;
        cx.notify();
    }

    /// Applies a frame from the shim; on [`OutOfSync`] the screen is
    /// unchanged and the caller asks for a full frame.
    pub fn apply_frame(&mut self, frame: &Frame, cx: &mut Context<Self>) -> Result<(), OutOfSync> {
        self.screen.apply(frame)?;
        cx.notify();
        Ok(())
    }

    pub fn theme(&self) -> &TerminalTheme {
        &self.theme
    }

    /// The theme with the default colours the program changed.
    pub fn effective_theme(&self) -> TerminalTheme {
        let colors = self.screen.default_colors;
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
        let text_system = window.text_system();
        let font = &self.font;
        let theme = self.effective_theme();
        self.grid.sync(&self.screen, &theme, |key| {
            let run = TextRun {
                len: key.text.len(),
                font: font.font(key.bold, key.italic),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            text_system.layout_line(&key.text, font.size, &[run], None)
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
