//! Title and snippet styling for history hits in Search and History.

use std::ops::Range;

use chasm_protocol::{Harness, HistoryHit, HistorySnippet};
use gpui::{Div, FontWeight, HighlightStyle, ParentElement, Styled, StyledText, div};

use crate::style::Typed as _;
use crate::{harness, style};

pub(crate) fn title(hit: &HistoryHit) -> Div {
    let title = if hit.title.is_empty() {
        StyledText::new("Untitled session")
    } else {
        let ranges = valid(&hit.title, &hit.title_matches, 0);
        StyledText::new(hit.title.clone())
            .with_highlights(ranges.into_iter().map(|r| (r, matched())))
    };
    div()
        .min_w_0()
        .truncate()
        .ty(style::ty::UI)
        .text_color(if hit.title.is_empty() {
            style::faint()
        } else {
            style::text()
        })
        .child(title)
}

pub(crate) fn snippet(hit: &HistoryHit) -> Option<Div> {
    hit.snippet.as_ref().map(|s| {
        let (text, ranges) = snippet_content(hit.harness, s);
        div()
            .min_w_0()
            .truncate()
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(StyledText::new(text).with_highlights(ranges))
    })
}

fn snippet_content(
    harness: Harness,
    snippet: &HistorySnippet,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let who = if snippet.user {
        "You: ".to_owned()
    } else {
        format!("{}: ", harness::short_name(harness))
    };
    let text = format!("{who}{}", snippet.text);
    let mut ranges = vec![(
        0..who.len(),
        HighlightStyle {
            color: Some(
                if snippet.user {
                    style::accent()
                } else {
                    style::run()
                }
                .into(),
            ),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        },
    )];
    ranges.extend(
        valid(&text, &snippet.matches, who.len())
            .into_iter()
            .map(|r| (r, matched())),
    );
    (text, ranges)
}

/// `ranges` of `text` that are valid to highlight, in order.
fn valid(text: &str, ranges: &[(u32, u32)], shift: usize) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = ranges
        .iter()
        .map(|&(s, e)| (s as usize + shift)..(e as usize + shift))
        .filter(|r| {
            r.start < r.end
                && r.end <= text.len()
                && text.is_char_boundary(r.start)
                && text.is_char_boundary(r.end)
        })
        .collect();
    out.sort_by_key(|r| r.start);
    out.dedup_by(|b, a| b.start < a.end);
    out
}

/// How a search hit's matched text reads: the accent, semibold, with no
/// box, as the palette, minimap and composer mark theirs. A background
/// can't be rounded or padded in a text run, and a square one reads as a
/// block against the line.
fn matched() -> HighlightStyle {
    HighlightStyle {
        color: Some(style::accent().into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_matches_are_shifted_past_the_speaker_prefix() {
        for (user, prefix) in [(true, "You: "), (false, "Antigravity: ")] {
            let snippet = HistorySnippet {
                user,
                text: "héllo".into(),
                matches: vec![(3, 6)],
            };
            let (text, highlights) = snippet_content(Harness::Agy, &snippet);
            assert_eq!(text, format!("{prefix}héllo"));
            assert_eq!(highlights.len(), 2);
            assert_eq!(&text[highlights[0].0.clone()], prefix);
            assert_eq!(&text[highlights[1].0.clone()], "llo");
        }
    }

    #[test]
    fn only_valid_ranges_are_highlighted() {
        let text = "You: héllo";
        // "hé", shifted past "You: ".
        assert_eq!(valid(text, &[(0, 3)], 5), vec![5..8]);
        // Inside the é, past the end, empty.
        assert!(valid(text, &[(1, 2)], 5).is_empty());
        assert!(valid(text, &[(0, 40)], 5).is_empty());
        assert!(valid(text, &[(3, 3)], 5).is_empty());
        // Of overlapping ranges, the first stays.
        assert_eq!(valid(text, &[(3, 6), (0, 3), (1, 5)], 5), vec![5..8, 8..11]);
    }
}
