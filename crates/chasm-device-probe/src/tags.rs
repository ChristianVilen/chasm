//! SwiftUI views with their exact lines, from a build that has them, put
//! together with what is known of a host's views without them.

use std::path::Path;

use chasm_protocol::{DevicePart, DevicePlace, DeviceSource, SourceCertainty};

use crate::code::{Code, short};
use crate::debug_info::Root;
use crate::plain;
use crate::read::Tag;
use crate::views::{CALLERS, HOLDERS, holds, meet, near};

/// Views that have nothing in them, only over or under them.
const LEAVES: [&str; 11] = [
    "Text",
    "Image",
    "AsyncImage",
    "Color",
    "Shape",
    "TextField",
    "SecureField",
    "TextEditor",
    "Slider",
    "ProgressView",
    "Canvas",
];

/// A tagged view on the screen.
struct Placed<'a> {
    tag: &'a Tag,
    name: &'a str,
    at: DevicePlace,
    /// Its place in the list of those that are in the project.
    parent: Option<usize>,
    seen: [f32; 4],
}

/// The name that people write for a type.
fn name(kind: &str) -> &str {
    match short(kind) {
        "_ShapeView" => "Shape",
        name => name,
    }
}

fn area(frame: &[f32; 4]) -> f32 {
    frame[2] * frame[3]
}

fn same(a: &[f32; 4], b: &[f32; 4]) -> bool {
    (0..4).all(|i| near(a[i], b[i]))
}

/// Of `placed` the innermost one that holds `frame`.
fn innermost(placed: &[Placed<'_>], frame: &[f32; 4]) -> Option<usize> {
    let mut found: Option<usize> = None;
    for (i, p) in placed.iter().enumerate() {
        if LEAVES.contains(&p.name) || !holds(&p.tag.frame, frame) {
            continue;
        }
        // Of two alike the later one is in the other.
        if found.is_none_or(|f| area(&p.tag.frame) <= area(&placed[f].tag.frame) + 1.) {
            found = Some(i);
        }
    }
    found
}

/// The tagged views of a host, for what else is found in it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lines(Vec<([f32; 4], DeviceSource)>);

impl Lines {
    /// The line of what a view at `frame` is in or part of.
    pub fn around(&self, frame: &[f32; 4]) -> Option<DeviceSource> {
        let holding = self.0.iter().filter(|(f, _)| holds(f, frame));
        // The last of the smallest.
        let (_, source) =
            holding.reduce(|a, b| if area(&b.0) <= area(&a.0) + 1. { b } else { a })?;
        Some(DeviceSource {
            certainty: SourceCertainty::Near,
            ..source.clone()
        })
    }
}

/// Puts the tagged views `tags` of a host among its parts, which are those
/// from `start` on and in part `host`. What a part and a tagged view both
/// tell of becomes one with the exact line. Gives the lines of the host.
pub(crate) fn put(
    parts: &mut Vec<DevicePart>,
    start: usize,
    host: u32,
    clip: &[f32; 4],
    tags: &[&Tag],
    root: &Root,
    code: &mut Code,
) -> Lines {
    let mut placed: Vec<Placed<'_>> = Vec::new();
    for tag in tags {
        let seen = meet(&tag.frame, clip);
        let Some(file) = root.own(Path::new(&tag.file)).filter(|_| area(&seen) > 0.) else {
            continue;
        };
        placed.push(Placed {
            name: name(&tag.kind),
            at: DevicePlace {
                file,
                line: Some(tag.at[0]),
                column: Some(tag.at[1]),
                function: None,
            },
            parent: innermost(&placed, &tag.frame),
            seen,
            tag,
        });
    }
    let mut lines = Lines::default();
    if placed.is_empty() {
        return lines;
    }
    let known = parts.split_off(start);
    for (i, p) in placed.iter().enumerate() {
        let above = || std::iter::successors(p.parent, |i| placed[*i].parent);
        // The app's views that it is in are where the way to it led through.
        let mut callers: Vec<DevicePlace> = Vec::new();
        for i in above().filter(|i| placed[*i].tag.own) {
            if callers.last() != Some(&placed[i].at) && callers.len() < CALLERS {
                callers.push(placed[i].at.clone());
            }
        }
        let view = if p.tag.own {
            Some(p.name)
        } else {
            above().find(|i| placed[*i].tag.own).map(|i| placed[i].name)
        };
        let declared = view.and_then(|v| code.declared(v));
        let declared = declared.filter(|d| !d.one_of_several).map(|d| d.at);
        let source = DeviceSource {
            at: p.at.clone(),
            certainty: SourceCertainty::Line,
            view: view.map(plain),
            declared,
            callers,
            uses: Vec::new(),
            edited: false,
        };
        lines.0.push((p.tag.frame, source.clone()));
        parts.push(DevicePart {
            parent: Some(p.parent.map_or(host, |above| (start + above) as u32)),
            name: plain(p.name),
            frame: p.seen,
            draws: !HOLDERS.contains(&p.name),
            source: Some(source),
            ..DevicePart::default()
        });
        debug_assert_eq!(parts.len(), start + i + 1);
    }
    // Where each known part went.
    let mut went: Vec<u32> = Vec::new();
    for mut part in known {
        let twin = (placed.iter())
            .rposition(|p| p.name == part.name && same(&p.seen, &part.frame))
            .or_else(|| {
                // `Text("a").padding()` is a text and larger than it.
                let mut around = placed.iter().enumerate().filter(|(_, p)| {
                    LEAVES.contains(&p.name) && p.name == part.name && holds(&p.seen, &part.frame)
                });
                around.next_back().map(|(i, _)| i)
            });
        if let Some(twin) = twin {
            let at = start + twin;
            let it = &mut parts[at];
            it.text = it.text.take().or(part.text);
            it.identifier = it.identifier.take().or(part.identifier);
            it.draws |= part.draws;
            went.push(at as u32);
            continue;
        }
        let around = innermost(&placed, &part.frame);
        let before = part.parent.filter(|p| *p as usize >= start);
        let before = before.map(|p| went[p as usize - start]);
        let tagged = around.map(|i| (start + i) as u32);
        part.parent = match (before, tagged) {
            // The nearer one of the two.
            (Some(b), Some(t))
                if area(&parts[b as usize].frame) <= area(&parts[t as usize].frame) =>
            {
                Some(b)
            }
            (_, Some(t)) => Some(t),
            (b, None) => b.or(Some(host)),
        };
        let is_exact = (part.source.as_ref()).is_some_and(|s| s.certainty == SourceCertainty::Line);
        if !is_exact && let Some(source) = lines.around(&part.frame) {
            part.source = Some(source);
        }
        // It comes after the tagged views, but isn't over those in it: it may
        // be the background of one, or an element that is all of a screen.
        part.draws &= !placed.iter().any(|p| {
            !HOLDERS.contains(&p.name)
                && holds(&part.frame, &p.seen)
                && area(&p.seen) + 1. < area(&part.frame)
        });
        went.push(parts.len() as u32);
        parts.push(part);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(kind: &str, line: u32, frame: [f32; 4]) -> Tag {
        Tag {
            file: "/w/App/Rows.swift".into(),
            at: [line, 5],
            own: kind.starts_with("App."),
            kind: kind.into(),
            frame,
            ..Tag::default()
        }
    }

    fn part(parent: u32, name: &str, frame: [f32; 4]) -> DevicePart {
        DevicePart {
            parent: Some(parent),
            name: name.into(),
            frame,
            ..DevicePart::default()
        }
    }

    fn put_all(known: Vec<DevicePart>, tags: &[Tag]) -> (Vec<DevicePart>, Lines) {
        let mut parts = vec![part(0, "Host", [0., 0., 100., 100.])];
        parts.extend(known);
        let tags: Vec<&Tag> = tags.iter().collect();
        let root = Root::new(Path::new("/w"));
        let clip = [0., 0., 100., 100.];
        let lines = put(&mut parts, 1, 0, &clip, &tags, &root, &mut Code::default());
        (parts, lines)
    }

    fn told(part: &DevicePart) -> (&str, Option<u32>, String, SourceCertainty) {
        let source = part.source.as_ref().unwrap();
        (
            &part.name,
            part.parent,
            source.at.to_string(),
            source.certainty,
        )
    }

    #[test]
    fn a_view_and_its_tag_are_one_part_with_the_line() {
        let row = [0., 0., 100., 20.];
        let tags = [
            tag("App.Row", 3, row),
            tag("SwiftUI.HStack", 9, row),
            tag("SwiftUI.Text", 10, [0., 0., 40., 20.]),
            tag("SwiftUI.Button", 11, [60., 0., 40., 20.]),
        ];
        let text = DevicePart {
            text: Some("Open".into()),
            ..part(1, "Text", [5., 2., 30., 16.])
        };
        let known = vec![
            part(0, "HStack", row),
            text,
            // A button's own label, which nobody wrote.
            part(1, "Text", [65., 2., 30., 16.]),
        ];
        let (parts, _) = put_all(known, &tags);
        use SourceCertainty::{Line, Near};
        let at = |line: u32| format!("App/Rows.swift:{line}");
        let told: Vec<_> = parts[1..].iter().map(told).collect();
        assert_eq!(
            told,
            [
                ("Row", Some(0), at(3), Line),
                ("HStack", Some(1), at(9), Line),
                ("Text", Some(2), at(10), Line),
                ("Button", Some(2), at(11), Line),
                ("Text", Some(4), at(11), Near),
            ]
        );
        assert_eq!(parts[3].text.as_deref(), Some("Open"));
        let source = parts[3].source.as_ref().unwrap();
        assert_eq!(source.view.as_deref(), Some("Row"));
        assert_eq!(source.callers[0].to_string(), at(3));
    }

    #[test]
    fn what_is_out_of_sight_or_not_the_projects_is_left_out() {
        let mut other = tag("SwiftUI.Text", 1, [0., 0., 10., 10.]);
        other.file = "/elsewhere/A.swift".into();
        let below = tag("SwiftUI.Text", 2, [0., 200., 10., 10.]);
        let known = vec![part(0, "Text", [0., 0., 10., 10.])];
        let (parts, lines) = put_all(known.clone(), &[other, below]);
        assert_eq!(parts[1..], known);
        assert!(lines.around(&[0., 0., 5., 5.]).is_none());
    }

    #[test]
    fn what_has_no_line_isnt_over_what_is_in_it() {
        let tags = [tag("SwiftUI.Text", 1, [10., 10., 20., 20.])];
        let drawn = |name, frame| DevicePart {
            draws: true,
            ..part(0, name, frame)
        };
        let known = vec![
            drawn("Toolbar", [0., 0., 100., 100.]),
            drawn("Image", [12., 12., 5., 5.]),
        ];
        let (parts, _) = put_all(known, &tags);
        let draws: Vec<_> = parts[1..].iter().map(|p| (&*p.name, p.draws)).collect();
        assert_eq!(draws, [("Text", true), ("Toolbar", false), ("Image", true)]);
    }

    #[test]
    fn a_text_over_a_color_isnt_in_it() {
        let tags = [
            tag("SwiftUI.ZStack", 1, [0., 0., 50., 50.]),
            tag("SwiftUI.Color", 2, [0., 0., 50., 50.]),
            tag("SwiftUI.Text", 3, [10., 10., 20., 20.]),
        ];
        let (parts, lines) = put_all(Vec::new(), &tags);
        assert_eq!(parts[3].parent, Some(1));
        let label = lines.around(&[12., 12., 5., 5.]).unwrap();
        assert_eq!(label.at.line, Some(3));
    }
}
