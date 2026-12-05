//! The platform's text input for a [`TerminalPane`]: input methods, dead
//! keys and typed text.
//!
//! The platform edits a document holding only the text being composed
//! (the preedit), drawn over the grid at the cursor; text already sent to
//! the program can't be edited. Committed text goes to the [`Keyboard`]
//! (`crate::keyboard`), which sends it as the key that typed it or as an
//! input method's commit. Cancelling a composition sends nothing.

use std::ops::Range;

use chasm_shim_protocol::Width;
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Entity, FocusHandle, InputHandler, IntoElement,
    Pixels, ShapedLine, SharedString, Styled, TextAlign, TextRun, UTF16Selection, UnderlineStyle,
    WeakEntity, Window, canvas, fill, point, px, size,
};

use crate::geometry::CellGeometry;
use crate::pane::TerminalPane;
use crate::theme::hsla;
use crate::view::TerminalView;

/// Text an input method is composing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preedit {
    pub text: String,
    /// The input method's selection in `text`, in UTF-16 units: the
    /// clause being converted, or the caret.
    pub selected: Range<usize>,
}

impl Preedit {
    fn len_utf16(&self) -> usize {
        self.text.encode_utf16().count()
    }
}

/// `range` clamped to `len`, start no later than end.
fn clamp(range: Range<usize>, len: usize) -> Range<usize> {
    let start = range.start.min(len);
    start..range.end.clamp(start, len)
}

/// `text` with its UTF-16 `range` replaced by `with`, and the UTF-16
/// offset `with` starts at.
fn splice(text: &str, range: Range<usize>, with: &str) -> (String, usize) {
    let range = clamp(range, text.encode_utf16().count());
    let bytes = byte_offset(text, range.start)..byte_offset(text, range.end);
    let start = text[..bytes.start].encode_utf16().count();
    let mut out = text.to_owned();
    out.replace_range(bytes, with);
    (out, start)
}

/// The byte offset of UTF-16 offset `utf16` in `text`, clamped to it.
fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units >= utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// Paints the preedit over `view`'s grid and registers the pane's input
/// handler. Goes over the grid element, which lays out the geometry it
/// uses.
pub(crate) fn ime_layer(
    pane: WeakEntity<TerminalPane>,
    view: Entity<TerminalView>,
    focus_handle: FocusHandle,
    preedit: Option<Preedit>,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, (), window, cx| {
            let handler = TerminalInputHandler {
                pane,
                view: view.clone(),
            };
            window.handle_input(&focus_handle, handler, cx);
            if preedit.is_some() {
                // The cursor or the pane may have moved under the
                // candidate window.
                window.invalidate_character_coordinates();
            }
            if let Some(preedit) = preedit
                && let Some(layout) = PreeditLayout::new(&view, &preedit, window, cx)
            {
                layout.paint(&view, &preedit, window, cx);
            }
        },
    )
    .absolute()
    .size_full()
}

/// Where the preedit goes: at the cursor, moved left to fit.
struct PreeditLayout {
    line: ShapedLine,
    origin: gpui::Point<Pixels>,
    geometry: CellGeometry,
}

impl PreeditLayout {
    fn new(
        view: &Entity<TerminalView>,
        preedit: &Preedit,
        window: &mut Window,
        cx: &App,
    ) -> Option<Self> {
        let view = view.read(cx);
        let geometry = view.geometry()?;
        let cursor = cursor_cell(view, &geometry)?;
        let font = view.font();
        let theme = view.effective_theme();
        let selected = byte_offset(&preedit.text, preedit.selected.start)
            ..byte_offset(&preedit.text, preedit.selected.end);
        let stroke = geometry.stroke();
        // The selected clause is underlined thicker than the rest.
        let runs: Vec<TextRun> = [
            (0..selected.start, stroke),
            (selected.clone(), stroke * 2.),
            (selected.end..preedit.text.len(), stroke),
        ]
        .into_iter()
        .filter(|(range, _)| !range.is_empty())
        .map(|(range, thickness)| TextRun {
            len: range.len(),
            font: font.font(false, false),
            color: hsla(theme.foreground),
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness,
                color: Some(hsla(theme.foreground)),
                wavy: false,
            }),
            strikethrough: None,
        })
        .collect();
        // One line, at the cursor; a line break is as wide as a space.
        let text = preedit.text.replace(['\n', '\r'], " ");
        let line =
            window
                .text_system()
                .shape_line(SharedString::from(text), font.size, &runs, None);
        let right = geometry.bounds.right();
        let width = line.width + caret_width(&geometry);
        let x = if cursor.left() + width > right {
            (right - width).max(geometry.bounds.left())
        } else {
            cursor.left()
        };
        Some(Self {
            line,
            origin: point(x, cursor.top()),
            geometry,
        })
    }

    /// The bounds of the preedit's UTF-16 `range`, at least a cell wide.
    fn bounds(&self, preedit: &Preedit, range: Range<usize>) -> Bounds<Pixels> {
        let start = self
            .line
            .x_for_index(byte_offset(&preedit.text, range.start));
        let end = self.line.x_for_index(byte_offset(&preedit.text, range.end));
        let cell = self.geometry.cell_size();
        Bounds::new(
            point(self.origin.x + start, self.origin.y),
            size((end - start).max(cell.width), cell.height),
        )
    }

    fn paint(
        &self,
        view: &Entity<TerminalView>,
        preedit: &Preedit,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = view.read(cx).effective_theme();
        let cell = self.geometry.cell_size();
        let caret = caret_width(&self.geometry);
        let backing = Bounds::new(
            self.origin,
            size((self.line.width + caret).max(cell.width), cell.height),
        );
        // A preedit wider than the pane is cut at its edge.
        let mask = ContentMask {
            bounds: self.geometry.bounds,
        };
        window.with_content_mask(Some(mask), |window| {
            window.paint_quad(fill(backing, hsla(theme.background)));
            self.line
                .paint(self.origin, cell.height, TextAlign::Left, None, window, cx)
                .ok();
            if preedit.selected.is_empty() {
                let at = self.bounds(preedit, preedit.selected.clone());
                let beam = Bounds::new(at.origin, size(caret, cell.height));
                window.paint_quad(fill(beam, hsla(theme.cursor)));
            }
        });
    }
}

/// The width of the caret drawn in an empty selection.
fn caret_width(geometry: &CellGeometry) -> Pixels {
    geometry.stroke().max(px(1.5))
}

/// The bounds of the cell the cursor is in, hidden or not; a wide
/// grapheme's first cell.
fn cursor_cell(view: &TerminalView, g: &CellGeometry) -> Option<Bounds<Pixels>> {
    let screen = view.screen()?;
    let cursor = screen.cursor;
    let row = usize::from(cursor.row).min(screen.rows.len().saturating_sub(1));
    let mut col = usize::from(cursor.col).min(usize::from(screen.size.0).saturating_sub(1));
    let cells = &screen.rows.get(row)?.cells;
    if col > 0 && cells.get(col).map(|c| c.width) == Some(Width::Spacer) {
        col -= 1;
    }
    Some(g.cells_bounds(col, row, 1))
}

/// The platform's text input, editing the pane's preedit.
struct TerminalInputHandler {
    pane: WeakEntity<TerminalPane>,
    view: Entity<TerminalView>,
}

impl TerminalInputHandler {
    fn preedit(&self, cx: &App) -> Option<Preedit> {
        self.pane.upgrade()?.read(cx).preedit.clone()
    }
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        // A selection even with nothing composed, so the candidate window
        // can be placed at the cursor.
        let range = self.preedit(cx).map_or(0..0, |p| p.selected);
        Some(UTF16Selection {
            range,
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.preedit(cx).map(|p| 0..p.len_utf16())
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        // Only ranges of whole characters in the preedit: an adjusted
        // range is written through a pointer the platform may not pass.
        let _ = adjusted;
        let text = self.preedit(cx)?.text;
        let bytes = byte_offset(&text, range.start)..byte_offset(&text, range.end);
        let units = |b: usize| text[..b].encode_utf16().count();
        (range.start <= range.end
            && units(bytes.start) == range.start
            && units(bytes.end) == range.end)
            .then(|| text[bytes].to_owned())
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        // A range edits the preedit, all of which is then committed.
        let text = match (range, self.preedit(cx)) {
            (Some(range), Some(preedit)) => splice(&preedit.text, range, text).0,
            _ => text.to_owned(),
        };
        if let Some(pane) = self.pane.upgrade() {
            pane.update(cx, |pane, cx| pane.insert_text(&text, window, cx));
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(pane) = self.pane.upgrade() else {
            return;
        };
        let new_len = text.encode_utf16().count();
        let selected = selected.unwrap_or(new_len..new_len);
        // A range replaces part of the preedit; otherwise all of it.
        let (text, offset) = match (range, self.preedit(cx)) {
            (Some(range), Some(preedit)) => splice(&preedit.text, range, text),
            _ => (text.to_owned(), 0),
        };
        let preedit = (!text.is_empty()).then(|| {
            let len = text.encode_utf16().count();
            Preedit {
                selected: clamp(selected.start + offset..selected.end + offset, len),
                text,
            }
        });
        pane.update(cx, |pane, cx| pane.mark_text(preedit, window, cx));
    }

    // Unmarking keeps the composed text: it's committed.
    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        if let (Some(pane), Some(preedit)) = (self.pane.upgrade(), self.preedit(cx)) {
            pane.update(cx, |pane, cx| pane.insert_text(&preedit.text, window, cx));
        }
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut App) {
        if let (Some(pane), Some(text)) = (self.pane.upgrade(), item.text()) {
            pane.update(cx, |pane, cx| pane.paste_text(text, cx));
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let preedit = self.preedit(cx).unwrap_or(Preedit {
            text: String::new(),
            selected: 0..0,
        });
        let layout = PreeditLayout::new(&self.view, &preedit, window, cx)?;
        Some(layout.bounds(&preedit, range))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    // Held keys repeat, as in a terminal, instead of offering accents.
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{byte_offset, splice};

    #[test]
    fn splice_replaces_a_utf16_range() {
        assert_eq!(splice("かな", 1..2, "字"), ("か字".into(), 1));
        assert_eq!(splice("a😀b", 1..3, "x"), ("axb".into(), 1));
        assert_eq!(splice("ab", 5..9, "c"), ("abc".into(), 2));
    }

    #[test]
    fn utf16_offsets_map_to_byte_offsets() {
        let text = "a愛😀b";
        assert_eq!(byte_offset(text, 0), 0);
        assert_eq!(byte_offset(text, 1), 1);
        assert_eq!(byte_offset(text, 2), 4);
        // The emoji is two UTF-16 units.
        assert_eq!(byte_offset(text, 4), 8);
        assert_eq!(byte_offset(text, 9), text.len());
    }
}
