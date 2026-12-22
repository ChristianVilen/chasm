//! Chips: ranges of the text drawn as a label in a rounded box, which the
//! caret, selection and deletion treat as one unit. The text under a chip
//! is unchanged; only its display is.

use std::ops::Range;

use gpui::{Hsla, SharedString};

use crate::buffer::Selection;

/// A range of the text shown as a chip; see [`crate::Editor::set_chips`].
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    /// The text the chip stands for, in UTF-8 bytes.
    pub range: Range<usize>,
    /// An SVG asset drawn before the label.
    pub icon: Option<SharedString>,
    pub icon_color: Hsla,
    /// The label's parts and their colors, in order. Spaces in them don't
    /// break the line: a chip wraps as one word.
    pub label: Vec<(SharedString, Hsla)>,
    pub background: Hsla,
    pub border: Option<Hsla>,
    /// Shown on hover.
    pub tooltip: Option<SharedString>,
    /// It stays a chip whatever is typed against it; see
    /// [`crate::Editor::set_chip_spacing`].
    pub held: bool,
}

/// Room at either end of a chip's label, inside its box.
pub(crate) const PAD: char = '\u{202F}';
/// Stands in for a chip's icon and the gap after it: two figure spaces,
/// about an em, which don't break the line.
pub(crate) const ICON: &str = "\u{2007}\u{2007}";

/// What a chip shows in the laid-out text, in parts: its padding, its
/// icon's place if it has one, and its label's parts in their colors.
pub(crate) fn display_parts(chip: &Chip) -> Vec<(String, Option<Hsla>)> {
    let mut out = vec![(PAD.to_string(), None)];
    if chip.icon.is_some() {
        out.push((ICON.to_owned(), None));
    }
    for (part, color) in &chip.label {
        let part = part.chars().map(|c| if c == ' ' { '\u{00A0}' } else { c });
        out.push((part.collect(), Some(*color)));
    }
    out.push((PAD.to_string(), None));
    out
}

/// Where each chip's text is in the buffer and in the laid-out text,
/// which shows each chip's label in place of its text.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DisplayMap {
    /// In order, not overlapping.
    pub spans: Vec<Span>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Span {
    pub buffer: Range<usize>,
    pub display: Range<usize>,
}

impl DisplayMap {
    /// The laid-out offset of buffer `offset`. One inside a chip goes to
    /// its start, or its end with `end`.
    pub fn to_display(&self, offset: usize, end: bool) -> usize {
        let mut delta: isize = 0;
        for span in &self.spans {
            if offset <= span.buffer.start {
                break;
            }
            if offset < span.buffer.end {
                return if end {
                    span.display.end
                } else {
                    span.display.start
                };
            }
            delta = span.display.end as isize - span.buffer.end as isize;
        }
        (offset as isize + delta) as usize
    }

    /// The buffer offset of laid-out `offset`; one inside a chip goes to
    /// its nearer edge.
    pub fn to_buffer(&self, offset: usize) -> usize {
        let mut delta: isize = 0;
        for span in &self.spans {
            if offset <= span.display.start {
                break;
            }
            if offset < span.display.end {
                let nearer_start = offset - span.display.start < span.display.end - offset;
                return if nearer_start {
                    span.buffer.start
                } else {
                    span.buffer.end
                };
            }
            delta = span.buffer.end as isize - span.display.end as isize;
        }
        (offset as isize + delta) as usize
    }
}

/// The chips of `chips` that fit `text`: in order, not overlapping, on
/// char boundaries and not empty.
pub(crate) fn valid(text: &str, chips: Vec<Chip>) -> Vec<Chip> {
    let mut chips: Vec<Chip> = chips
        .into_iter()
        .filter(|c| {
            c.range.start < c.range.end
                && c.range.end <= text.len()
                && text.is_char_boundary(c.range.start)
                && text.is_char_boundary(c.range.end)
        })
        .collect();
    chips.sort_by_key(|c| c.range.start);
    let mut end = 0;
    chips.retain(|c| {
        let fits = c.range.start >= end;
        if fits {
            end = c.range.end;
        }
        fits
    });
    chips
}

fn inside(range: &Range<usize>, offset: usize) -> bool {
    range.start < offset && offset < range.end
}

/// `selection` with no end inside a chip of `ranges`: a caret that moved
/// there from `from` goes on past the chip, one placed in it goes to the
/// nearer edge, and a selection grows to take in the chips it reaches.
pub(crate) fn snap(ranges: &[Range<usize>], selection: Selection, from: usize) -> Selection {
    let empty = selection.anchor == selection.head;
    let mut head = selection.head;
    let mut anchor = selection.anchor;
    for range in ranges {
        if inside(range, head) {
            head = if empty {
                match head.cmp(&from) {
                    std::cmp::Ordering::Greater => range.end,
                    std::cmp::Ordering::Less => range.start,
                    std::cmp::Ordering::Equal if head - range.start < range.end - head => {
                        range.start
                    }
                    std::cmp::Ordering::Equal => range.end,
                }
            } else if head > anchor {
                range.end
            } else {
                range.start
            };
        }
        if !empty && inside(range, anchor) {
            anchor = if head >= anchor {
                range.start
            } else {
                range.end
            };
        }
    }
    if empty {
        anchor = head;
    }
    Selection {
        anchor,
        head,
        ..selection
    }
}

/// The chip of `ranges` a deletion at caret `head` takes whole: the one
/// before it going back, the one after it going forward.
pub(crate) fn deleted(ranges: &[Range<usize>], head: usize, forward: bool) -> Option<Range<usize>> {
    ranges
        .iter()
        .find(|r| {
            if forward {
                r.start == head
            } else {
                r.end == head
            }
        })
        .cloned()
}

/// Where the chips at `ranges` are after an edit put `new` bytes in place
/// of `edit`; one it reached into is gone.
pub(crate) fn follow(ranges: &mut Vec<Range<usize>>, edit: &Range<usize>, new: usize) {
    ranges.retain_mut(|r| {
        if edit.end <= r.start {
            *r = r.start - edit.len() + new..r.end - edit.len() + new;
            return true;
        }
        r.end <= edit.start
    });
}

/// `range` grown to take in the chips of `ranges` it reaches into.
pub(crate) fn widen(ranges: &[Range<usize>], range: Range<usize>) -> Range<usize> {
    let mut out = range;
    for r in ranges {
        if inside(r, out.start) {
            out.start = r.start;
        }
        if inside(r, out.end) {
            out.end = r.end;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Affinity;

    fn map() -> DisplayMap {
        // "ab[chip 4..10]cd": buffer 2..8 shows as display 2..5.
        DisplayMap {
            spans: vec![Span {
                buffer: 2..8,
                display: 2..5,
            }],
        }
    }

    #[test]
    fn offsets_map_around_a_chip() {
        let m = map();
        assert_eq!(m.to_display(1, false), 1);
        assert_eq!(m.to_display(2, false), 2);
        assert_eq!(m.to_display(4, false), 2);
        assert_eq!(m.to_display(4, true), 5);
        assert_eq!(m.to_display(8, false), 5);
        assert_eq!(m.to_display(10, false), 7);
        assert_eq!(m.to_buffer(2), 2);
        assert_eq!(m.to_buffer(3), 2);
        assert_eq!(m.to_buffer(4), 8);
        assert_eq!(m.to_buffer(5), 8);
        assert_eq!(m.to_buffer(7), 10);
    }

    fn caret(at: usize) -> Selection {
        Selection {
            anchor: at,
            head: at,
            affinity: Affinity::Downstream,
        }
    }

    #[test]
    fn a_caret_steps_over_a_chip() {
        let chip = 3..9;
        let chips = std::slice::from_ref(&chip);
        // Moving right from its start lands past it; left from its end
        // lands before it.
        assert_eq!(snap(chips, caret(4), 3).head, 9);
        assert_eq!(snap(chips, caret(8), 9).head, 3);
        // Placed inside, it goes to the nearer edge.
        assert_eq!(snap(chips, caret(4), 4).head, 3);
        assert_eq!(snap(chips, caret(8), 8).head, 9);
        assert_eq!(snap(chips, caret(8), 8).anchor, 9);
        // Outside, it stays.
        assert_eq!(snap(chips, caret(2), 1), caret(2));
    }

    #[test]
    fn a_selection_takes_in_the_chips_it_reaches() {
        let chip = 3..9;
        let chips = std::slice::from_ref(&chip);
        let sel = Selection {
            anchor: 0,
            head: 5,
            affinity: Affinity::Downstream,
        };
        assert_eq!(snap(chips, sel, 4).range(), 0..9);
        let back = Selection {
            anchor: 12,
            head: 5,
            affinity: Affinity::Downstream,
        };
        assert_eq!(snap(chips, back, 6).range(), 3..12);
        let from_inside = Selection {
            anchor: 5,
            head: 12,
            affinity: Affinity::Downstream,
        };
        assert_eq!(snap(chips, from_inside, 11).range(), 3..12);
    }

    #[test]
    fn deleting_next_to_a_chip_takes_it_whole() {
        let chips = [3..9, 12..14];
        assert_eq!(deleted(&chips, 9, false), Some(3..9));
        assert_eq!(deleted(&chips, 3, true), Some(3..9));
        assert_eq!(deleted(&chips, 10, false), None);
        assert_eq!(widen(&chips, 5..13), 3..14);
        assert_eq!(widen(&chips, 0..3), 0..3);
    }

    #[test]
    fn chips_that_dont_fit_the_text_are_dropped() {
        let chip = |range: Range<usize>| Chip {
            range,
            icon: None,
            icon_color: gpui::black(),
            label: vec![],
            background: gpui::black(),
            border: None,
            tooltip: None,
            held: false,
        };
        let text = "é abc def";
        let kept = valid(
            text,
            vec![chip(7..10), chip(1..3), chip(3..6), chip(4..8), chip(9..20)],
        );
        let ranges: Vec<_> = kept.iter().map(|c| c.range.clone()).collect();
        // 1 is inside é; 4..8 overlaps 3..6; 9..20 runs past the end.
        assert_eq!(ranges, [3..6, 7..10]);
    }

    #[test]
    fn a_label_keeps_its_spaces_from_breaking() {
        let chip = Chip {
            range: 0..1,
            icon: Some("icons/file.svg".into()),
            icon_color: gpui::black(),
            label: vec![("a b".into(), gpui::black()), (" c".into(), gpui::black())],
            background: gpui::black(),
            border: None,
            tooltip: None,
            held: false,
        };
        let shown: String = display_parts(&chip).into_iter().map(|(t, _)| t).collect();
        assert_eq!(shown, "\u{202F}\u{2007}\u{2007}a\u{a0}b\u{a0}c\u{202F}");
    }
}
