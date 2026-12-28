//! Writing a video: the films' pictures with what was done drawn over them.

use std::sync::Arc;

use chasm_device_capture::Patch;
use gpui::{Bounds, SharedString, point, px, size};
use resvg::{tiny_skia, usvg};

use super::super::follow::{Look, Shape};
use super::super::geometry::{Placed, Shape as ScreenShape};
use super::super::marks::{self, Mark};
use super::plan::{Piece, Plan};
use super::story::{Film, SECOND, Story};
use crate::svg_draw::fonts;

/// The lines a caption may have: what was done and why it failed take three.
const LINES: usize = 3;
/// From one line to the next, in the text's size.
const LINE: f32 = 1.35;
/// How wide a letter is on average, in the text's size.
const LETTER: f32 = 0.52;

/// Writes the video of `plan` to the user's downloads and returns the file:
/// `None` if it was called off.
#[cfg(target_os = "macos")]
pub(super) fn save(
    story: &Story,
    plan: &Plan,
    name: &str,
    progress: &dyn Fn(f32) -> bool,
) -> Result<Option<std::path::PathBuf>, String> {
    use chasm_device_capture::{Drawn, ExportError, Part, export};
    use std::io::ErrorKind;

    let home = crate::paths::home_dir().ok_or("there is no home directory")?;
    let dir = home.join("Downloads");
    let file = (1..)
        .map(|n| match n {
            1 => format!("{name}.mp4"),
            n => format!("{name} {n}.mp4"),
        })
        .find(|file| !dir.join(file).exists())
        .expect("a name is free");
    let mut drawing = plan.draws(story).then(|| Drawing::new(story, plan));
    let (whole, room) = match &drawing {
        Some(drawing) => (
            (drawing.area.0, drawing.area.1 + drawing.room),
            drawing.room,
        ),
        None => (plan.size, 0),
    };
    let part = |piece: &Piece| match piece {
        Piece::Film { film, from, until } => {
            let film = &story.films[*film];
            Part::Film {
                index: film.index.clone(),
                from_ns: from - film.t0,
                until_ns: until - film.t0,
            }
        }
        Piece::Card { gap, long } => {
            let gap = &story.gaps[*gap];
            let lasted = (gap.to - gap.from) as f64 / SECOND as f64;
            let lasted = crate::fmt::duration(lasted.round() as i64);
            Part::Card {
                grey: card(whole, &gap.why.says(), &lasted),
                for_ns: *long,
            }
        }
    };
    let parts: Vec<Part> = plan.pieces.iter().map(part).collect();
    let draws = drawing.is_some();
    let mut at = |piece, ns| match &mut drawing {
        Some(drawing) => drawing.at(piece, ns),
        None => Vec::new(),
    };
    let drawn = draws.then_some(Drawn { room, at: &mut at });
    let file = dir.join(file);
    match export(&file, whole, &parts, drawn, progress) {
        Ok(()) => Ok(Some(file)),
        Err(ExportError::CalledOff) => Ok(None),
        Err(ExportError::Io(why)) => Err(match why.kind() {
            ErrorKind::PermissionDenied => "no permission".to_owned(),
            ErrorKind::StorageFull => "the disk is full".to_owned(),
            ErrorKind::ReadOnlyFilesystem => "the disk is read-only".to_owned(),
            // Of the folder, or of the recording that is read.
            ErrorKind::NotFound => "a file or folder is missing".to_owned(),
            kind => kind.to_string(),
        }),
        Err(why) => Err(why.to_string()),
    }
}

/// What is drawn over a video. The same is drawn once.
struct Drawing<'a> {
    story: &'a Story,
    plan: &'a Plan,
    /// The films' part of the picture, and the rows below it for captions.
    area: (u32, u32),
    room: u32,
    text: f32,
    marks: (Vec<Shape>, usize, Option<Arc<Patch>>),
    caption: Option<(usize, Option<Arc<Patch>>)>,
}

impl<'a> Drawing<'a> {
    fn new(story: &'a Story, plan: &'a Plan) -> Self {
        // Pixels share their colour in fours.
        let area = (
            plan.size.0.next_multiple_of(2),
            plan.size.1.next_multiple_of(2),
        );
        let text = area.0.min(area.1) as f32 / 24.;
        let lines = |says: &SharedString| wrapped(says, letters(area.0, text)).len().min(LINES);
        let most = plan.captions.iter().map(|c| lines(&c.says)).max();
        let room = most.map_or(0., |lines| text * (LINE * lines as f32 + 1.4));
        Self {
            story,
            plan,
            area,
            room: (room as u32).next_multiple_of(2),
            text,
            marks: Default::default(),
            caption: None,
        }
    }

    /// What to draw `ns` into the film of a piece.
    fn at(&mut self, piece: usize, ns: u64) -> Vec<Arc<Patch>> {
        let Some(&Piece::Film { film: number, .. }) = self.plan.pieces.get(piece) else {
            return Vec::new();
        };
        let film = &self.story.films[number];
        let t = film.t0 + ns;
        let look = Look {
            t,
            back: true,
            still: false,
        };
        let mut shapes = self.story.deeds.shapes(look).0;
        shapes.extend(self.story.deeds.own_shapes(t));
        if (&self.marks.0, self.marks.1) != (&shapes, number) {
            let drawn = drawn(&shapes, self.story, film, self.area).map(Arc::new);
            self.marks = (shapes, number, drawn);
        }
        let captions = &self.plan.captions;
        let said = captions.iter().position(|c| (c.from..c.until).contains(&t));
        if self.caption.as_ref().map(|(n, _)| *n) != said {
            self.caption = said.map(|n| {
                let place = (self.area.0, self.area.1, self.room);
                (
                    n,
                    caption(&captions[n].says, place, self.text).map(Arc::new),
                )
            });
        }
        let said = self.caption.as_ref().and_then(|(_, patch)| patch.clone());
        self.marks.2.clone().into_iter().chain(said).collect()
    }
}

/// Where a film's picture is in a movie that has `area` for it: from where on,
/// and how large.
fn fitted(film: (u32, u32), area: (u32, u32)) -> [f32; 4] {
    let [width, height, across, down] = [film.0, film.1, area.0, area.1].map(|v| v as f32);
    let scale = (across / width).min(down / height);
    let (width, height) = (width * scale, height * scale);
    [(across - width) / 2., (down - height) / 2., width, height]
}

/// The marks of `shapes` over a picture of `film`, as large beside the app as
/// in the pane.
fn drawn(shapes: &[Shape], story: &Story, film: &Film, area: (u32, u32)) -> Option<Patch> {
    if shapes.is_empty() {
        return None;
    }
    let size_of = film.index.size();
    let screen = story.screens.iter().find(|s| s.id == film.screen);
    let shape = (screen.or(story.screens.last()).and_then(ScreenShape::of))
        .unwrap_or(ScreenShape::PHONE)
        .turned_as(size_of.0, size_of.1);
    let screen = Bounds::new(
        point(px(0.), px(0.)),
        size(px(shape.width), px(shape.height)),
    );
    let placed = Placed {
        screen,
        shape,
        scale: 1.,
    };
    let marks = marks::drawn(shapes, placed);
    let [left, top, width, height] = fitted(size_of, area);
    let scale = width / shape.width;

    // No more than what they cover, and nothing beside the picture.
    let mut cover = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for mark in &marks {
        let corners = match mark {
            Mark::Ring { bounds, .. } => vec![bounds.origin, bounds.bottom_right()],
            Mark::Filled { points, .. } => points.clone(),
        };
        for at in corners.iter().map(|at| at.map(f32::from)) {
            let [x0, y0, x1, y1] = cover;
            cover = [x0.min(at.x), y0.min(at.y), x1.max(at.x), y1.max(at.y)];
        }
    }
    let x0 = (left + cover[0] * scale - 2.).max(left).floor();
    let y0 = (top + cover[1] * scale - 2.).max(top).floor();
    let x1 = (left + cover[2] * scale + 2.).min(left + width).ceil();
    let y1 = (top + cover[3] * scale + 2.).min(top + height).ceil();
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut pixmap = tiny_skia::Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32)?;
    let place = tiny_skia::Transform::from_row(scale, 0., 0., scale, left - x0, top - y0);
    for mark in &marks {
        draw(mark, place, &mut pixmap);
    }
    Some(Patch {
        left: x0 as u32,
        top: y0 as u32,
        width: pixmap.width(),
        height: pixmap.height(),
        rgba: pixmap.take(),
    })
}

fn draw(mark: &Mark, place: tiny_skia::Transform, on: &mut tiny_skia::Pixmap) {
    let paint = |color: gpui::Rgba| {
        let mut paint = tiny_skia::Paint {
            anti_alias: true,
            ..Default::default()
        };
        let part = |v: f32| v.clamp(0., 1.);
        let [r, g, b, a] = [color.r, color.g, color.b, color.a].map(part);
        if let Some(color) = tiny_skia::Color::from_rgba(r, g, b, a) {
            paint.set_color(color);
        }
        paint
    };
    let winding = tiny_skia::FillRule::Winding;
    match mark {
        Mark::Ring {
            bounds,
            corner,
            line,
            fill,
            color,
        } => {
            // Its line is within its bounds.
            let line = f32::from(*line);
            if let Some(whole) = rounded(*bounds, f32::from(*corner)) {
                on.fill_path(&whole, &paint(*fill), winding, place, None);
            }
            let middle = bounds.dilate(px(-line / 2.));
            if let Some(middle) = rounded(middle, f32::from(*corner) - line / 2.) {
                let stroke = tiny_skia::Stroke {
                    width: line,
                    ..Default::default()
                };
                on.stroke_path(&middle, &paint(*color), &stroke, place, None);
            }
        }
        Mark::Filled { points, color } => {
            let mut path = tiny_skia::PathBuilder::new();
            for (n, at) in points.iter().map(|at| at.map(f32::from)).enumerate() {
                match n {
                    0 => path.move_to(at.x, at.y),
                    _ => path.line_to(at.x, at.y),
                }
            }
            path.close();
            if let Some(path) = path.finish() {
                on.fill_path(&path, &paint(*color), winding, place, None);
            }
        }
    }
}

fn rounded(bounds: Bounds<gpui::Pixels>, corner: f32) -> Option<tiny_skia::Path> {
    /// How far the handles of a quarter of a circle are from its middle.
    const ROUND: f32 = 0.447_715;
    let [x0, y0] = [bounds.left(), bounds.top()].map(f32::from);
    let [x1, y1] = [bounds.right(), bounds.bottom()].map(f32::from);
    let r = corner.min((x1 - x0) / 2.).min((y1 - y0) / 2.).max(0.);
    let h = r * ROUND;
    let mut path = tiny_skia::PathBuilder::new();
    path.move_to(x0 + r, y0);
    path.line_to(x1 - r, y0);
    path.cubic_to(x1 - h, y0, x1, y0 + h, x1, y0 + r);
    path.line_to(x1, y1 - r);
    path.cubic_to(x1, y1 - h, x1 - h, y1, x1 - r, y1);
    path.line_to(x0 + r, y1);
    path.cubic_to(x0 + h, y1, x0, y1 - h, x0, y1 - r);
    path.line_to(x0, y0 + r);
    path.cubic_to(x0, y0 + h, x0 + h, y0, x0 + r, y0);
    path.close();
    path.finish()
}

/// How many letters of `text` go beside each other in a movie.
fn letters(across: u32, text: f32) -> f32 {
    across as f32 * 0.92 / (text * LETTER)
}

/// `says` in lines of no more than about `most` letters.
fn wrapped(says: &str, most: f32) -> Vec<String> {
    // Those of Chinese, Japanese and Korean are twice as wide.
    let one = |c: char| match c >= '\u{1100}' && !('\u{2000}'..'\u{2e80}').contains(&c) {
        true => 2.,
        false => 1.,
    };
    let wide = |s: &str| -> f32 { s.chars().map(one).sum() };
    let mut lines: Vec<String> = Vec::new();
    for word in says.split_whitespace() {
        match lines.last_mut() {
            Some(line) if wide(line) + 1. + wide(word) <= most => {
                line.push(' ');
                line.push_str(word);
                continue;
            }
            _ => lines.push(String::new()),
        }
        // One wider than a line is broken where that is full.
        for c in word.chars() {
            let line = lines.last_mut().expect("pushed above");
            match line.is_empty() || wide(line) + one(c) <= most {
                true => line.push(c),
                false => lines.push(c.into()),
            }
        }
    }
    lines
}

/// `says` in the room `down` high below `top`, made smaller where a line is
/// wider than the movie.
fn caption(says: &str, (across, top, down): (u32, u32, u32), text: f32) -> Option<Patch> {
    let mut lines = wrapped(says, letters(across, text));
    if lines.len() > LINES {
        lines.truncate(LINES);
        lines.last_mut()?.push('…');
    }
    let mut pixmap = tiny_skia::Pixmap::new(across, down)?;
    let options = usvg::Options {
        fontdb: fonts(),
        ..Default::default()
    };
    let (middle, line) = (across as f32 / 2., text * LINE);
    let first = (down as f32 - line * lines.len() as f32) / 2.;
    for (n, says) in lines.iter().enumerate() {
        let svg = svg_of(
            (across, line.ceil() as u32),
            "",
            &label(says, line * 0.72, "#f2f2f2"),
            text,
        );
        let tree = usvg::Tree::from_str(&svg, &options).ok()?;
        let wide = tree.root().abs_bounding_box().width();
        let scale = (across as f32 * 0.94 / wide.max(1.)).min(1.);
        let place = tiny_skia::Transform::from_row(
            scale,
            0.,
            0.,
            scale,
            middle * (1. - scale),
            first + line * (n as f32 + (1. - scale) / 2.),
        );
        resvg::render(&tree, place, &mut pixmap.as_mut());
    }
    Some(Patch {
        left: 0,
        top,
        width: across,
        height: down,
        rgba: pixmap.take(),
    })
}

/// A still of `size` that says `says`, a grey level for each pixel.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn card((width, height): (u32, u32), says: &str, lasted: &str) -> Arc<[u8]> {
    const GROUND: u8 = 28;
    let text = width.min(height) as f32 / 22.;
    let mut lines = wrapped(says, 30.);
    lines.push(lasted.to_owned());
    let top = height as f32 / 2. - text * 1.4 * (lines.len() as f32 - 1.) / 2.;
    let labels: String = (lines.iter().enumerate())
        .map(|(n, line)| {
            let ink = if n + 1 == lines.len() { "#999" } else { "#eee" };
            label(line, top + text * 1.4 * n as f32, ink)
        })
        .collect();
    let ground = "<rect width=\"100%\" height=\"100%\" fill=\"#1c1c1c\"/>";
    let svg = svg_of((width, height), ground, &labels, text);
    match crate::chat::markup::drawn(&svg, width, height) {
        Some(rgba) => rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect(),
        None => vec![GROUND; width as usize * height as usize].into(),
    }
}

fn label(says: &str, y: f32, ink: &str) -> String {
    let says = (says.replace('&', "&amp;"))
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!("<text x=\"50%\" y=\"{y}\" fill=\"{ink}\">{says}</text>")
}

fn svg_of((width, height): (u32, u32), ground: &str, labels: &str, text: f32) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\">{ground}\
         <g font-family=\"Helvetica\" font-size=\"{text}\" text-anchor=\"middle\">{labels}</g></svg>"
    )
}

#[cfg(test)]
mod tests {
    use chasm_device_protocol::journal::Entry;
    use chasm_device_protocol::{Actor, InputEvent, Point, TouchPhase};

    use super::super::plan::Wishes;
    use super::super::story::tests::story_of;
    use super::*;

    /// The part of the movie that a patch covers: left, top, right, bottom.
    fn covers(patch: &Patch) -> [u32; 4] {
        let inked = |n: &usize| patch.rgba[n * 4 + 3] > 0;
        let wide = patch.width as usize;
        let all: Vec<_> = (0..wide * patch.height as usize).filter(inked).collect();
        let x = |n: &usize| patch.left + (n % wide) as u32;
        let y = |n: &usize| patch.top + (n / wide) as u32;
        [
            all.iter().map(x).min().unwrap(),
            all.iter().map(y).min().unwrap(),
            all.iter().map(x).max().unwrap(),
            all.iter().map(y).max().unwrap(),
        ]
    }

    #[test]
    fn a_turned_device_s_marks_are_on_its_picture() {
        let story = story_of(&[0.], Vec::new(), 10.);
        let film = &story.films[0];
        let finger = |x, y| {
            [Shape::Finger {
                at: Point::new(x, y),
                strength: 1.,
                held: None,
            }]
        };
        // The film is as large as the movie, with three pixels to a point.
        let patch = drawn(&finger(100., 200.), &story, film, (1206, 2622)).unwrap();
        let [left, top, right, bottom] = covers(&patch);
        assert!((left + right).abs_diff(600) <= 3 && (top + bottom).abs_diff(1200) <= 3);

        // In a movie of the device on its side it is upright in the middle.
        let area = (2622, 1206);
        let [at, _, wide, tall] = fitted(film.index.size(), area);
        assert!((tall - 1206.).abs() < 0.1 && (at + wide / 2. - 1311.).abs() < 0.1);
        let patch = drawn(&finger(201., 437.), &story, film, area).unwrap();
        let [left, top, right, bottom] = covers(&patch);
        assert!((left + right).abs_diff(2622) <= 3 && (top + bottom).abs_diff(1206) <= 3);
        // Nothing is drawn beside it.
        let patch = drawn(&finger(1., 437.), &story, film, area).unwrap();
        assert!(covers(&patch)[0] as f32 >= at.floor());
        assert!(drawn(&finger(900., 437.), &story, film, area).is_none());
    }

    #[test]
    fn a_finger_is_drawn_anew_only_while_it_changes() {
        let touch = |phase| Entry::Input {
            actor: Actor::User,
            event: InputEvent::Touch {
                finger: 0,
                phase,
                at: Point::new(100., 200.),
                edge: None,
            },
            action: None,
            error: None,
        };
        let entries = vec![(2., touch(TouchPhase::Down)), (3., touch(TouchPhase::Up))];
        let story = story_of(&[0.], entries, 10.);
        let wishes = Wishes {
            taps: true,
            skip: false,
        };
        let plan = Plan::of(&story, 0, story.end, wishes).unwrap();
        let mut drawing = Drawing::new(&story, &plan);
        assert!(drawing.room > 0);
        let mut at = |ms: u64| drawing.at(0, ms * SECOND / 1000);
        assert!(at(1000).is_empty());
        let [down, still, going, gone, after] = [2200, 2700, 3300, 3900, 9000].map(&mut at);
        // The mark and what is said.
        assert_eq!(down.len(), 2);
        assert!(Arc::ptr_eq(&down[0], &still[0]) && Arc::ptr_eq(&down[1], &still[1]));
        assert!(!Arc::ptr_eq(&still[0], &going[0]) && Arc::ptr_eq(&still[1], &going[1]));
        assert_eq!((gone.len(), after.len()), (1, 0));
    }
}
