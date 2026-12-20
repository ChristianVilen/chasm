//! Release notes as the update sheet draws them: a block per release,
//! newest first, each group's name in a gutter beside its entries, and
//! the entries' Markdown (`**bold**`, `` `code` ``, `[text](url)`) inline.

use chasm_ui::inline_text::{Chip, InlineText, Link, Segment};
use chasm_update::ReleaseNotes;
use chasm_update::changelog::Kind;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    FontWeight, Hsla, InteractiveElement as _, ParentElement, SharedString, Styled, div, px,
};

use crate::style;
use crate::style::Typed as _;

/// `markdown`'s inline marks as segments, its plain text in the
/// surrounding colour. A code span naming a key (`esc`, `⇧⌘M`) is a key
/// cap.
pub fn segments(markdown: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut rest = markdown;
    let flush = |plain: &mut String, out: &mut Vec<Segment>| {
        if !plain.is_empty() {
            out.push(Segment {
                text: std::mem::take(plain).into(),
                ..Segment::default()
            });
        }
    };
    while let Some(c) = rest.chars().next() {
        let span = match c {
            '*' if rest.starts_with("**") => {
                closed(&rest[2..], "**").map(|(inner, len)| (bold(inner), len + 2))
            }
            '`' => closed(&rest[1..], "`").map(|(inner, len)| (code(inner), len + 1)),
            '[' => link(rest),
            _ => None,
        };
        match span {
            Some((segment, len)) => {
                flush(&mut plain, &mut out);
                out.push(segment);
                rest = &rest[len..];
            }
            None => {
                plain.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    flush(&mut plain, &mut out);
    out
}

/// The text before `end` in `s`, and how far past `end` it goes.
fn closed<'a>(s: &'a str, end: &str) -> Option<(&'a str, usize)> {
    let at = s.find(end)?;
    (at > 0).then(|| (&s[..at], at + end.len()))
}

/// `[text](url)` at the start of `s`.
fn link(s: &str) -> Option<(Segment, usize)> {
    let (text, after) = closed(&s[1..], "](")?;
    let rest = &s[1 + after..];
    let (url, len) = closed(rest, ")")?;
    let segment = Segment {
        text: SharedString::from(text.to_owned()),
        color: Some(style::accent().into()),
        link: Some(Link::Url(SharedString::from(url.to_owned()))),
        ..Segment::default()
    };
    Some((segment, 1 + after + len))
}

fn bold(text: &str) -> Segment {
    Segment {
        text: SharedString::from(text.to_owned()),
        weight: Some(FontWeight::SEMIBOLD),
        color: Some(style::strong().into()),
        ..Segment::default()
    }
}

/// Whether a code span names a key: `esc`, or modifiers and a key.
fn is_key(text: &str) -> bool {
    let mods = text.trim_end_matches(|c: char| !"⇧⌘⌥⌃".contains(c));
    text == "esc"
        || (!mods.is_empty()
            && mods.chars().all(|c| "⇧⌘⌥⌃".contains(c))
            && text[mods.len()..].chars().count() == 1)
}

fn code(text: &str) -> Segment {
    if is_key(text) {
        // In the UI face, as key caps are.
        return Segment {
            text: SharedString::from(text.to_owned()),
            scale: Some(11. / 13.),
            color: Some(style::text2().into()),
            chip: Some(Chip {
                background: style::panel2().into(),
                border: Some(style::edge().into()),
                radius: style::radius::R4,
                pad_x: px(4.),
                pad_top: px(0.),
                pad_bottom: px(0.),
                icon: None,
                joins_next: false,
            }),
            ..Segment::default()
        };
    }
    code_chip(text, style::panel2().into())
}

/// A code span on `background`.
pub fn code_chip(text: &str, background: Hsla) -> Segment {
    Segment {
        text: SharedString::from(text.to_owned()),
        family: Some(style::mono()),
        features: Some(chasm_ui::tokens::font::code()),
        scale: Some(style::ty::CAPTION.size.0 / style::ty::UI.size.0),
        color: Some(style::strong().into()),
        chip: Some(Chip {
            background,
            border: None,
            radius: style::radius::R4,
            pad_x: px(5.),
            pad_top: px(1.5),
            pad_bottom: px(1.5),
            icon: None,
            joins_next: false,
        }),
        ..Segment::default()
    }
}

/// Text with Markdown marks, wrapping.
pub fn inline(markdown: &str) -> InlineText {
    InlineText::new(segments(markdown))
}

/// The releases, newest first.
pub fn releases(notes: &[ReleaseNotes], cx: &gpui::App) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .children(notes.iter().enumerate().map(|(i, r)| release(i, r, cx)))
}

fn release(i: usize, notes: &ReleaseNotes, cx: &gpui::App) -> gpui::Div {
    let head = div()
        .flex()
        .items_center()
        .gap(style::space::S10)
        .pt(style::space::S16)
        .pb(style::space::S10)
        .child(
            div()
                .ty(style::ty::UI)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style::strong())
                .child(SharedString::from(notes.version.to_string())),
        )
        .children(notes.date.as_deref().map(|d| {
            div()
                .ty_beside(style::ty::CAPTION, style::ty::UI, cx)
                .text_color(style::faint())
                .child(SharedString::from(super::long_date(d)))
        }));
    let version = notes.version.to_string();
    div()
        .debug_selector(|| format!("update-release-{version}"))
        .flex()
        .flex_col()
        .when(i > 0, |d| {
            d.mt(style::space::S4)
                .border_t_1()
                .border_color(style::border())
        })
        .child(head)
        .children(notes.groups.iter().enumerate().map(|(g, group)| {
            let breaking = group.kind == Kind::Breaking;
            div()
                .debug_selector(|| format!("update-group-{version}-{}", group.kind.label()))
                .flex()
                .gap(style::space::S14)
                .when(g > 0, |d| d.mt(style::space::S12))
                .child(
                    div()
                        .flex_none()
                        .w(style::r(88.))
                        .pt(style::r(3.))
                        .ty(style::ty::MICRO)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if breaking {
                            style::wait()
                        } else {
                            style::faint()
                        })
                        .child(SharedString::from(group.kind.label().to_uppercase())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(style::space::S6)
                        .ty(style::ty::UI)
                        .text_color(if breaking {
                            style::text()
                        } else {
                            style::text2()
                        })
                        .children(group.entries.iter().map(|e| div().child(inline(e)))),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looks(markdown: &str) -> Vec<(String, &'static str)> {
        segments(markdown)
            .into_iter()
            .map(|s| {
                let look = match (&s.link, s.weight, &s.chip, &s.family) {
                    (Some(_), ..) => "link",
                    (_, Some(_), ..) => "bold",
                    (_, _, Some(_), Some(_)) => "code",
                    (_, _, Some(_), None) => "key",
                    _ => "plain",
                };
                (s.text.to_string(), look)
            })
            .collect()
    }

    #[test]
    fn entries_mark_bold_code_keys_and_links() {
        assert_eq!(
            looks("**Merge.** Run `chasm x` or press `⇧⌘M`, `esc` or see [docs](https://x.y)."),
            [
                ("Merge.".into(), "bold"),
                (" Run ".into(), "plain"),
                ("chasm x".into(), "code"),
                (" or press ".into(), "plain"),
                ("⇧⌘M".into(), "key"),
                (", ".into(), "plain"),
                ("esc".into(), "key"),
                (" or see ".into(), "plain"),
                ("docs".into(), "link"),
                (".".into(), "plain"),
            ]
        );
    }

    #[test]
    fn unclosed_marks_stay_text() {
        assert_eq!(looks("a ` b ** c [d"), [("a ` b ** c [d".into(), "plain")]);
    }
}
