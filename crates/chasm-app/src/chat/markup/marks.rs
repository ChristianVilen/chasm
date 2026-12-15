//! The marks drawn on an image, in its own pixels, and the SVG that draws
//! them: the overlay shows that SVG over the picture and Done renders it
//! into the picture, so what the user sees is what the agent gets.

use std::fmt::Write as _;

use chasm_ui::tokens::color::ink;
use gpui::{Point, point};

/// A point in the image's pixels.
pub type P = Point<f32>;

/// What a drag or a click on the picture does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Move,
    Arrow,
    Box,
    Highlight,
    Text,
}

impl Tool {
    pub const ALL: [Tool; 5] = [
        Tool::Move,
        Tool::Arrow,
        Tool::Box,
        Tool::Highlight,
        Tool::Text,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Move => "Move",
            Tool::Arrow => "Arrow",
            Tool::Box => "Box",
            Tool::Highlight => "Highlight",
            Tool::Text => "Text",
        }
    }

    /// The key that picks it.
    pub fn key(self) -> &'static str {
        match self {
            Tool::Move => "V",
            Tool::Arrow => "A",
            Tool::Box => "R",
            Tool::Highlight => "H",
            Tool::Text => "T",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// From its tail to its head.
    Arrow { from: P, to: P },
    /// An outline between two opposite corners.
    Box { from: P, to: P },
    /// A wide translucent stroke through its points.
    Highlight { points: Vec<P> },
    /// A numbered callout, its top left at `at`, its words of one or more
    /// lines.
    Callout { at: P, text: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub shape: Shape,
    /// Its index in [`ink::INKS`].
    pub ink: usize,
}

/// A rectangle in the image's pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn between(a: P, b: P) -> Self {
        Rect {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }

    pub fn contains(&self, p: P) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }

    pub fn dilate(&self, by: f32) -> Self {
        Rect {
            x: self.x - by,
            y: self.y - by,
            w: self.w + by * 2.,
            h: self.h + by * 2.,
        }
    }
}

/// The one stroke width and text size of an image's marks: scaled to
/// the image, so that they survive a downscale and read at the fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub stroke: f32,
    /// How far the halo reaches past a stroke on each side.
    pub halo: f32,
    pub text: f32,
}

impl Metrics {
    pub fn of(width: f32, height: f32) -> Self {
        let stroke = (width.max(height) * 0.004).max(3.);
        Metrics {
            stroke,
            halo: (stroke * 0.35).max(1.5),
            text: (stroke * 2.6).max(12.),
        }
    }

    pub fn highlight(&self) -> f32 {
        self.stroke * 4.
    }

    /// A callout's line height.
    pub fn line(&self) -> f32 {
        self.text * 1.3
    }

    /// The space above and below a callout's lines.
    fn pad(&self) -> f32 {
        self.text * 0.3
    }

    /// A one-line callout's height, and the width of its rounded end,
    /// which holds its number.
    pub fn cap(&self) -> f32 {
        self.line() + self.pad() * 2.
    }
}

/// Where a callout's parts go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalloutBox {
    pub rect: Rect,
    pub radius: f32,
    /// The middle of its number's disc, and the disc's radius.
    pub badge: P,
    pub badge_r: f32,
    /// Where its lines start, and the middle of the first line.
    pub text_x: f32,
    pub first_y: f32,
}

/// A callout of `lines` lines, the widest `text_w` across, at `at`.
pub fn callout_box(at: P, lines: usize, text_w: f32, m: &Metrics) -> CalloutBox {
    let (cap, pad) = (m.cap(), m.pad());
    let h = lines.max(1) as f32 * m.line() + pad * 2.;
    let text_x = at.x + cap;
    CalloutBox {
        rect: Rect {
            x: at.x,
            y: at.y,
            w: cap + text_w + pad * 2.5,
            h,
        },
        radius: cap / 2.,
        badge: point(at.x + cap / 2., at.y + cap / 2.),
        badge_r: m.text * 0.62,
        text_x,
        first_y: at.y + pad + m.line() / 2.,
    }
}

/// Where a callout placed with its number at `p` has its top left.
pub fn callout_at(p: P, m: &Metrics) -> P {
    point(p.x - m.cap() / 2., p.y - m.cap() / 2.)
}

/// A rough width for `text` at `m`'s size, until it is measured.
pub fn estimate(text: &str, m: &Metrics) -> f32 {
    let widest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    widest as f32 * m.text * 0.56
}

/// The marks, and the steps back and forward through them.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    pub list: Vec<Mark>,
    undo: Vec<Vec<Mark>>,
    redo: Vec<Vec<Mark>>,
}

impl Marks {
    pub fn new(list: Vec<Mark>) -> Self {
        Marks {
            list,
            ..Default::default()
        }
    }

    /// Makes the change from `before` to the marks as they are a step.
    pub fn record(&mut self, before: Vec<Mark>) {
        if before != self.list {
            self.undo.push(before);
            self.redo.clear();
        }
    }

    /// Changes the marks as `f` does, as one step.
    pub fn edit(&mut self, f: impl FnOnce(&mut Vec<Mark>)) {
        let before = self.list.clone();
        f(&mut self.list);
        self.record(before);
    }

    pub fn undo(&mut self) -> bool {
        let Some(before) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.list, before));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(after) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.list, after));
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

/// The number of the callout at `ix` of `list`: its place among the
/// callouts, from 1.
pub fn number(list: &[Mark], ix: usize) -> usize {
    list[..ix.min(list.len())]
        .iter()
        .filter(|m| matches!(m.shape, Shape::Callout { .. }))
        .count()
        + 1
}

/// The words of `list`'s callouts, in their numbers' order.
pub fn callouts(list: &[Mark]) -> Vec<String> {
    list.iter()
        .filter_map(|m| match &m.shape {
            Shape::Callout { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// `shape` moved by `d`.
pub fn moved(shape: &Shape, d: P) -> Shape {
    match shape {
        Shape::Arrow { from, to } => Shape::Arrow {
            from: *from + d,
            to: *to + d,
        },
        Shape::Box { from, to } => Shape::Box {
            from: *from + d,
            to: *to + d,
        },
        Shape::Highlight { points } => Shape::Highlight {
            points: points.iter().map(|p| *p + d).collect(),
        },
        Shape::Callout { at, text } => Shape::Callout {
            at: *at + d,
            text: text.clone(),
        },
    }
}

/// `to` turned about `from` to the nearest multiple of 45°.
pub fn snap45(from: P, to: P) -> P {
    let d = to - from;
    let len = (d.x * d.x + d.y * d.y).sqrt();
    if len == 0. {
        return to;
    }
    let step = std::f32::consts::FRAC_PI_4;
    let angle = (d.y.atan2(d.x) / step).round() * step;
    point(from.x + len * angle.cos(), from.y + len * angle.sin())
}

/// `to` moved so that `from` and it are a square's opposite corners.
pub fn square(from: P, to: P) -> P {
    let d = to - from;
    let side = d.x.abs().max(d.y.abs());
    point(from.x + side.copysign(d.x), from.y + side.copysign(d.y))
}

fn dist(a: P, b: P) -> f32 {
    let d = a - b;
    (d.x * d.x + d.y * d.y).sqrt()
}

/// How far `p` is from the segment from `a` to `b`.
fn segment_dist(p: P, a: P, b: P) -> f32 {
    let ab = b - a;
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 == 0. {
        return dist(p, a);
    }
    let ap = p - a;
    let t = ((ap.x * ab.x + ap.y * ab.y) / len2).clamp(0., 1.);
    dist(p, point(a.x + ab.x * t, a.y + ab.y * t))
}

/// Whether `p` is inside triangle `t`, whichever way it is wound.
fn in_triangle(p: P, t: [P; 3]) -> bool {
    let side = |a: P, b: P| (p.x - b.x) * (a.y - b.y) - (a.x - b.x) * (p.y - b.y);
    let (d1, d2, d3) = (side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0]));
    let neg = d1 < 0. || d2 < 0. || d3 < 0.;
    let pos = d1 > 0. || d2 > 0. || d3 > 0.;
    !(neg && pos)
}

/// The area mark `mark` covers. A callout's is `boxed`, if measured.
pub fn bounds(mark: &Mark, m: &Metrics, boxed: Option<Rect>) -> Rect {
    let reach = |r: Rect, by: f32| r.dilate(by);
    match &mark.shape {
        Shape::Arrow { from, to } => reach(Rect::between(*from, *to), m.stroke * 2.4),
        Shape::Box { from, to } => reach(Rect::between(*from, *to), m.stroke / 2. + m.halo),
        Shape::Highlight { points } => {
            let first = points.first().copied().unwrap_or_default();
            let (lo, hi) = points.iter().fold((first, first), |(lo, hi), p| {
                (
                    point(lo.x.min(p.x), lo.y.min(p.y)),
                    point(hi.x.max(p.x), hi.y.max(p.y)),
                )
            });
            reach(Rect::between(lo, hi), m.highlight() / 2.)
        }
        Shape::Callout { at, text } => boxed
            .unwrap_or_else(|| callout_box(*at, text.lines().count(), estimate(text, m), m).rect),
    }
}

/// The topmost mark of `list` at `p`, within `slack` of its stroke.
/// `boxes` holds each callout's measured area.
pub fn hit(list: &[Mark], p: P, slack: f32, m: &Metrics, boxes: &[Option<Rect>]) -> Option<usize> {
    let near = |reach: f32| reach + slack + m.halo;
    (0..list.len()).rev().find(|&ix| match &list[ix].shape {
        Shape::Arrow { from, to } => {
            let (_, head) = arrow(*from, *to, m);
            segment_dist(p, *from, *to) <= near(m.stroke * 1.2)
                || in_triangle(p, head)
                || (0..3).any(|i| segment_dist(p, head[i], head[(i + 1) % 3]) <= near(m.stroke))
        }
        Shape::Box { from, to } => {
            let r = Rect::between(*from, *to);
            let corners = [
                point(r.x, r.y),
                point(r.x + r.w, r.y),
                point(r.x + r.w, r.y + r.h),
                point(r.x, r.y + r.h),
            ];
            (0..4).any(|i| segment_dist(p, corners[i], corners[(i + 1) % 4]) <= near(m.stroke))
        }
        Shape::Highlight { points } => match points.as_slice() {
            [one] => dist(p, *one) <= near(m.highlight() / 2.),
            many => many
                .windows(2)
                .any(|w| segment_dist(p, w[0], w[1]) <= near(m.highlight() / 2.)),
        },
        Shape::Callout { .. } => bounds(&list[ix], m, boxes.get(ix).copied().flatten())
            .dilate(slack)
            .contains(p),
    })
}

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}

/// `text` safe in SVG.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The type the callouts are set in, wherever the SVG is rendered.
const FONT: &str = "font-family=\"Inter, 'SF Pro Text', 'Helvetica Neue', Helvetica, Arial, \
                    'DejaVu Sans', 'Liberation Sans', sans-serif\" font-weight=\"600\"";

fn open(out: &mut String, w: f32, h: f32) {
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" \
         viewBox=\"0 0 {w} {h}\">"
    );
}

/// The id of line `line` of callout mark `ix` in [`measure_svg`].
pub fn line_id(ix: usize, line: usize) -> String {
    format!("m{ix}l{line}")
}

/// An SVG of each line of `list`'s callouts on its own, to measure.
pub fn measure_svg(list: &[Mark], m: &Metrics) -> String {
    let mut out = String::new();
    open(&mut out, 100., 100.);
    for (ix, mark) in list.iter().enumerate() {
        if let Shape::Callout { text, .. } = &mark.shape {
            for (j, line) in text.lines().enumerate() {
                let _ = write!(
                    out,
                    "<text id=\"{}\" x=\"0\" y=\"50\" font-size=\"{}\" xml:space=\"preserve\" \
                     {FONT}>{}</text>",
                    line_id(ix, j),
                    m.text,
                    escape(line)
                );
            }
        }
    }
    out.push_str("</svg>");
    out
}

/// An SVG `w` by `h` of `list`'s marks but `skip`, each callout's widest
/// line as `widths` has it.
pub fn svg(
    list: &[Mark],
    skip: Option<usize>,
    w: f32,
    h: f32,
    m: &Metrics,
    widths: &[f32],
) -> String {
    let mut out = String::new();
    open(&mut out, w, h);
    let mut callout = 0;
    for (ix, mark) in list.iter().enumerate() {
        let is_callout = matches!(mark.shape, Shape::Callout { .. });
        if is_callout {
            callout += 1;
        }
        if Some(ix) == skip {
            continue;
        }
        let i = mark.ink % ink::INKS.len();
        let (color, halo) = (hex(ink::INKS[i]), hex(ink::halo(i)));
        let round = "stroke-linecap=\"round\" stroke-linejoin=\"round\"";
        match &mark.shape {
            Shape::Arrow { from, to } => {
                let (shaft, head) = arrow(*from, *to, m);
                let head = format!(
                    "M{} {}L{} {}L{} {}Z",
                    head[0].x, head[0].y, head[1].x, head[1].y, head[2].x, head[2].y
                );
                for (paint, extra) in [(&halo, m.halo * 2.), (&color, 0.)] {
                    let _ = write!(
                        out,
                        "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{paint}\" \
                         stroke-width=\"{}\" {round}/>\
                         <path d=\"{head}\" fill=\"{paint}\" stroke=\"{paint}\" \
                         stroke-width=\"{}\" {round}/>",
                        from.x,
                        from.y,
                        shaft.x,
                        shaft.y,
                        m.stroke + extra,
                        m.stroke * 0.5 + extra,
                    );
                }
            }
            Shape::Box { from, to } => {
                let r = Rect::between(*from, *to);
                for (paint, width) in [(&halo, m.stroke + m.halo * 2.), (&color, m.stroke)] {
                    let _ = write!(
                        out,
                        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"none\" \
                         stroke=\"{paint}\" stroke-width=\"{width}\" {round}/>",
                        r.x, r.y, r.w, r.h
                    );
                }
            }
            Shape::Highlight { points } => {
                let mut pts: Vec<P> = points.clone();
                if pts.len() == 1 {
                    pts.push(pts[0] + point(0.01, 0.));
                }
                let pts: Vec<String> = pts.iter().map(|p| format!("{},{}", p.x, p.y)).collect();
                let _ = write!(
                    out,
                    "<polyline points=\"{}\" fill=\"none\" stroke=\"{color}\" \
                     stroke-opacity=\"0.38\" stroke-width=\"{}\" {round}/>",
                    pts.join(" "),
                    m.highlight()
                );
            }
            Shape::Callout { at, text } => {
                let b = callout_box(
                    *at,
                    text.lines().count(),
                    widths.get(ix).copied().unwrap_or(0.),
                    m,
                );
                let on = hex(ink::on(i));
                let _ = write!(
                    out,
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"{color}\" \
                     stroke=\"{halo}\" stroke-width=\"{}\"/>\
                     <circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{halo}\"/>\
                     <text x=\"{}\" y=\"{}\" font-size=\"{}\" fill=\"{color}\" \
                     text-anchor=\"middle\" dominant-baseline=\"central\" {FONT}>{callout}</text>",
                    b.rect.x,
                    b.rect.y,
                    b.rect.w,
                    b.rect.h,
                    b.radius,
                    m.halo * 2.,
                    b.badge.x,
                    b.badge.y,
                    b.badge_r,
                    b.badge.x,
                    b.badge.y,
                    m.text * 0.78,
                );
                for (j, line) in text.lines().enumerate() {
                    let _ = write!(
                        out,
                        "<text x=\"{}\" y=\"{}\" font-size=\"{}\" fill=\"{on}\" \
                         dominant-baseline=\"central\" xml:space=\"preserve\" {FONT}>{}</text>",
                        b.text_x,
                        b.first_y + j as f32 * m.line(),
                        m.text,
                        escape(line)
                    );
                }
            }
        }
    }
    out.push_str("</svg>");
    out
}

/// Where an arrow's shaft ends, under its head, and its head's tip and
/// the corners of its base.
fn arrow(from: P, to: P, m: &Metrics) -> (P, [P; 3]) {
    let d = to - from;
    let len = (d.x * d.x + d.y * d.y).sqrt().max(0.001);
    let dir = point(d.x / len, d.y / len);
    let normal = point(-dir.y, dir.x);
    let head = (m.stroke * 4.2).min(len * 0.6);
    let half = head * 0.58;
    let base = point(to.x - dir.x * head, to.y - dir.y * head);
    let shaft = point(to.x - dir.x * head * 0.7, to.y - dir.y * head * 0.7);
    (
        shaft,
        [
            to,
            point(base.x + normal.x * half, base.y + normal.y * half),
            point(base.x - normal.x * half, base.y - normal.y * half),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> Metrics {
        Metrics::of(1000., 500.)
    }

    fn mark(shape: Shape) -> Mark {
        Mark { shape, ink: 0 }
    }

    #[test]
    fn marks_scale_with_the_image_and_keep_a_floor() {
        assert!((Metrics::of(1500., 900.).stroke - 6.).abs() < 1e-4);
        assert_eq!(Metrics::of(200., 100.).stroke, 3.);
        assert_eq!(Metrics::of(200., 100.).text, 12.);
    }

    #[test]
    fn each_change_is_a_step_back_and_forward() {
        let mut marks = Marks::default();
        let arrow = mark(Shape::Arrow {
            from: point(0., 0.),
            to: point(10., 10.),
        });
        marks.edit(|l| l.push(arrow.clone()));
        marks.edit(|l| l[0].ink = 2);
        // A change that changes nothing is no step.
        marks.edit(|_| {});
        assert!(marks.undo());
        assert_eq!(marks.list, [arrow.clone()]);
        assert!(marks.undo());
        assert!(marks.list.is_empty() && !marks.undo());
        assert!(marks.redo() && marks.redo() && !marks.redo());
        assert_eq!(marks.list[0].ink, 2);
        // A new change drops the steps forward.
        marks.undo();
        marks.edit(|l| l.clear());
        assert!(!marks.can_redo());
    }

    #[test]
    fn callouts_are_numbered_in_order_among_the_marks() {
        let callout = |text: &str| {
            mark(Shape::Callout {
                at: point(0., 0.),
                text: text.into(),
            })
        };
        let list = [
            callout("one"),
            mark(Shape::Box {
                from: point(0., 0.),
                to: point(1., 1.),
            }),
            callout("two"),
        ];
        assert_eq!(
            (number(&list, 0), number(&list, 2), number(&list, 3)),
            (1, 2, 3)
        );
        assert_eq!(callouts(&list), ["one", "two"]);
    }

    #[test]
    fn a_mark_is_hit_on_its_stroke_and_the_top_one_wins() {
        let m = m();
        let list = [
            mark(Shape::Box {
                from: point(100., 100.),
                to: point(300., 200.),
            }),
            mark(Shape::Arrow {
                from: point(0., 150.),
                to: point(400., 150.),
            }),
        ];
        assert_eq!(hit(&list, point(200., 152.), 2., &m, &[]), Some(1));
        assert_eq!(hit(&list, point(200., 101.), 2., &m, &[]), Some(0));
        // A box is its outline: inside it is the picture.
        assert_eq!(hit(&list, point(200., 125.), 2., &m, &[]), None);
        let callout = [mark(Shape::Callout {
            at: point(10., 10.),
            text: "x".into(),
        })];
        let measured = Some(Rect {
            x: 10.,
            y: 10.,
            w: 80.,
            h: 20.,
        });
        assert_eq!(hit(&callout, point(85., 15.), 0., &m, &[measured]), Some(0));
        assert_eq!(hit(&callout, point(95., 15.), 0., &m, &[measured]), None);
    }

    #[test]
    fn shift_snaps_lines_to_45_degrees_and_boxes_to_squares() {
        let p = snap45(point(0., 0.), point(10., 9.));
        assert!((p.x - p.y).abs() < 0.001);
        let p = snap45(point(0., 0.), point(10., 1.));
        assert!(p.y.abs() < 0.001);
        assert_eq!(square(point(0., 0.), point(-10., 4.)), point(-10., 10.));
    }

    #[test]
    fn the_svg_draws_every_mark_but_the_one_being_edited() {
        let m = m();
        let list = [
            mark(Shape::Callout {
                at: point(10., 10.),
                text: "a <b>\nsecond".into(),
            }),
            mark(Shape::Highlight {
                points: vec![point(1., 1.)],
            }),
        ];
        let svg = svg(&list, None, 100., 50., &m, &[40., 0.]);
        assert!(svg.contains("a &lt;b&gt;") && svg.contains(">second<"));
        assert!(svg.contains("stroke-opacity=\"0.38\""));
        assert!(svg.contains(">1</text>"));
        let without = super::svg(&list, Some(0), 100., 50., &m, &[40., 0.]);
        assert!(!without.contains("second"));
        let measure = measure_svg(&list, &m);
        assert!(measure.contains(&format!("id=\"{}\"", line_id(0, 1))));
    }

    #[test]
    fn an_indented_callout_line_keeps_its_spaces() {
        let m = m();
        let list = [mark(Shape::Callout {
            at: point(10., 10.),
            text: "a\n   b".into(),
        })];
        let svg = svg(&list, None, 100., 50., &m, &[40.]);
        assert!(svg.contains("xml:space=\"preserve\""));
        assert!(svg.contains(">   b</text>"));
        let measure = measure_svg(&list, &m);
        assert!(measure.contains("xml:space=\"preserve\""));
        assert!(measure.contains(">   b</text>"));
    }

    #[test]
    fn an_arrowhead_wing_is_hit_off_the_shaft() {
        let m = m();
        let list = [mark(Shape::Arrow {
            from: point(0., 150.),
            to: point(400., 150.),
        })];
        // Off the shaft, on the upper wing of the head at the tip.
        let wing = point(390., 157.);
        assert_eq!(hit(&list, wing, 0., &m, &[]), Some(0));
        // Inside the head's filled triangle, off the shaft.
        assert_eq!(hit(&list, point(385., 158.), 0., &m, &[]), Some(0));
        assert_eq!(hit(&list, point(390., 180.), 0., &m, &[]), None);
    }
}
