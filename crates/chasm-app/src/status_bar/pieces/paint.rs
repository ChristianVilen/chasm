//! The shapes painted by hand: graphs, rings and cells. They are laid out
//! in whole device pixels, so their edges are sharp at every text size and
//! on every display.

use std::f32::consts::TAU;

use chasm_model::status_bar::GraphStyle;
use gpui::{
    AnyElement, Background, Bounds, Hsla, PathBuilder, PathStyle, Pixels, Point, StrokeOptions,
    Window, canvas, fill, point, prelude::*, px, size,
};
use lyon::path::{LineCap, LineJoin};

/// Device pixels per point and how much larger than the design's text the
/// window's is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub scale: f32,
    pub zoom: f32,
}

impl Grid {
    pub fn of(window: &Window) -> Self {
        Self {
            scale: window.scale_factor(),
            zoom: window.rem_size() / chasm_ui::tokens::REM,
        }
    }

    /// `points` at the design's text size in whole device pixels, one at
    /// the least.
    pub fn dots(self, points: f32) -> u32 {
        (points * self.zoom * self.scale).round().max(1.) as u32
    }

    /// As [`Self::dots`], but none for a length of none.
    fn gap(self, points: f32) -> u32 {
        (points * self.zoom * self.scale).round().max(0.) as u32
    }

    pub fn px(self, dots: f32) -> Pixels {
        px(dots / self.scale)
    }
}

/// A box `w` by `h` device pixels that `paint` draws in, given a function
/// from its own device pixels to the window's.
fn drawn(
    grid: Grid,
    (w, h): (u32, u32),
    paint: impl FnOnce(&dyn Fn(f32, f32) -> Point<Pixels>, &mut Window) + 'static,
) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let whole = |v: Pixels| (f32::from(v) * grid.scale).round();
            let (x, y) = (whole(bounds.origin.x), whole(bounds.origin.y));
            paint(&|dx, dy| point(grid.px(x + dx), grid.px(y + dy)), window);
        },
    )
    .flex_none()
    .w(grid.px(w as f32))
    .h(grid.px(h as f32))
    .into_any_element()
}

fn line(width: Pixels) -> PathBuilder {
    PathBuilder::stroke(width).with_style(PathStyle::Stroke(
        StrokeOptions::default()
            .with_line_width(f32::from(width))
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round)
            .with_tolerance(0.02),
    ))
}

/// A circle's edge in `track`, filled clockwise from the top by `share`.
pub fn ring(grid: Grid, side: f32, share: f32, track: Hsla, color: Background) -> AnyElement {
    let dots = grid.dots(side);
    drawn(grid, (dots, dots), move |at, window| {
        let width = grid.zoom * grid.scale * (side * 0.11).max(2.2_f32.min(side / 4.));
        let middle = dots as f32 / 2.;
        let r = middle - width / 2.;
        let on = |k: f32| {
            let angle = (k - 0.25) * TAU;
            at(middle + r * angle.cos(), middle + r * angle.sin())
        };
        let mut arc = |to: f32, color: Background| {
            let mut path = line(grid.px(width));
            path.move_to(on(0.));
            let radii = point(grid.px(r), grid.px(r));
            path.arc_to(radii, px(0.), to > 0.5, true, on(to.min(0.9999)));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        };
        arc(1., track.into());
        if share > 0. {
            arc(share, color);
        }
    })
}

/// What a graph shows, and between which values.
pub struct Graph {
    pub points: Vec<Option<f32>>,
    pub style: GraphStyle,
    pub min: Option<f32>,
    pub max: Option<f32>,
}

impl Graph {
    /// How far up each point is, 0 to 1.
    fn shares(&self) -> Vec<Option<f32>> {
        let known = || self.points.iter().flatten().filter(|v| v.is_finite());
        let min = (self.min).unwrap_or_else(|| known().fold(0., |a: f32, b| a.min(*b)));
        let max = (self.max).unwrap_or_else(|| known().fold(f32::MIN, |a, b| a.max(*b)));
        let span = max - min;
        (self.points.iter())
            .map(|v| {
                let v = v.filter(|v| v.is_finite())?;
                Some(match span > 0. && span.is_finite() {
                    true => ((v - min) / span).clamp(0., 1.),
                    false => 0.,
                })
            })
            .collect()
    }
}

/// The fewest places a line has: until there are as many readings, it
/// grows from the right, rather than squeeze in each new one.
const PLACES: usize = 40;

pub fn graph(
    grid: Grid,
    w: f32,
    h: f32,
    graph: &Graph,
    track: Hsla,
    color: Background,
) -> AnyElement {
    let (wide, tall) = (grid.dots(w), grid.dots(h));
    let (shares, style) = (graph.shares(), graph.style);
    drawn(grid, (wide, tall), move |at, window| {
        let (w, h) = (wide as f32, tall as f32);
        let unit = grid.zoom * grid.scale;
        let y = |share: f32| h - unit - (h - 2. * unit) * share;
        if style == GraphStyle::Bars {
            let step = w / shares.len().max(1) as f32;
            let gap = match step >= 3. {
                true => unit.round().clamp(1., (step / 2.).floor()),
                false => 0.,
            };
            for (i, share) in shares.iter().enumerate() {
                let Some(share) = share else { continue };
                let left = (i as f32 * step).round();
                let right = ((i + 1) as f32 * step).round() - gap;
                let top = y(*share).round().min(h - 1.);
                let bar = Bounds::from_corners(at(left, top), at(right.max(left + 1.), h));
                let round = grid.px(0.6 * unit).min(bar.size.width / 2.);
                window.paint_quad(fill(bar, color).corner_radii(round));
            }
            return;
        }
        // Inside the box by half the line, so its ends aren't cut.
        let half = 0.6 * unit;
        let step = (w - 2. * half) / (shares.len().max(PLACES) - 1) as f32;
        let left = w - half - step * shares.len().saturating_sub(1) as f32;
        // Where there are no readings yet, a track like a meter's.
        if left > 2. * unit {
            let track_at = Bounds::from_corners(at(0., h - unit.round().max(1.)), at(left, h));
            window.paint_quad(fill(track_at, track));
        }
        let places: Vec<_> = (shares.iter().enumerate())
            .map(|(i, share)| Some((left + i as f32 * step, y((*share)?))))
            .collect();
        for run in places.split(Option::is_none) {
            let run: Vec<(f32, f32)> = run.iter().flatten().copied().collect();
            let (Some(first), Some(last)) = (run.first(), run.last()) else {
                continue;
            };
            let mut over = line(grid.px(1.2 * unit));
            over.move_to(at(first.0, first.1));
            match run.len() {
                // A reading between two gaps is a dot.
                1 => over.line_to(at(first.0 + 0.01, first.1)),
                _ => run[1..].iter().for_each(|p| over.line_to(at(p.0, p.1))),
            }
            if style == GraphStyle::Area && run.len() > 1 {
                let mut under = PathBuilder::fill();
                under.move_to(at(first.0, h));
                run.iter().for_each(|p| under.line_to(at(p.0, p.1)));
                under.line_to(at(last.0, h));
                under.close();
                if let Ok(path) = under.build() {
                    window.paint_path(path, color.opacity(0.22));
                }
            }
            if let Ok(path) = over.build() {
                window.paint_path(path, color);
            }
        }
    })
}

/// Small squares in `rows` lines, no wider or taller together than `most`:
/// they shrink to fit.
pub fn cells(
    grid: Grid,
    cells: Vec<Option<Hsla>>,
    rows: usize,
    (side, gap, round): (f32, f32, f32),
    most: (f32, f32),
) -> AnyElement {
    let rows = rows.max(1);
    let columns = cells.len().div_ceil(rows).max(1);
    let (mut z, mut gap) = (grid.dots(side), grid.gap(gap));
    let along = |n: usize, z: u32, gap: u32| n as u32 * (z + gap) - gap;
    let fits = |z, gap| {
        along(columns, z, gap) <= grid.dots(most.0) && along(rows, z, gap) <= grid.dots(most.1)
    };
    while !fits(z, gap) && (z > 1 || gap > 0) {
        if gap > 0 && gap * 3 >= z {
            gap -= 1;
        } else {
            z -= 1;
        }
    }
    let extent = (along(columns, z, gap), along(rows, z, gap));
    drawn(grid, extent, move |at, window| {
        let round = grid.px((round * grid.zoom * grid.scale).min(z as f32 / 2.));
        for (i, color) in cells.into_iter().enumerate() {
            let Some(color) = color else { continue };
            let place = |n: usize| (n as u32 * (z + gap)) as f32;
            let cell = Bounds::new(
                at(place(i % columns), place(i / columns)),
                size(grid.px(z as f32), grid.px(z as f32)),
            );
            window.paint_quad(fill(cell, color).corner_radii(round));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shares(points: &[Option<f32>], min: Option<f32>, max: Option<f32>) -> Vec<Option<f32>> {
        Graph {
            points: points.to_vec(),
            style: GraphStyle::Area,
            min,
            max,
        }
        .shares()
    }

    #[test]
    fn a_graph_goes_from_0_or_its_lowest_to_its_highest_unless_told() {
        let some = |v: &[f32]| v.iter().copied().map(Some).collect::<Vec<_>>();
        assert_eq!(shares(&some(&[5., 10.]), None, None), some(&[0.5, 1.]));
        assert_eq!(shares(&some(&[-5., 5.]), None, None), some(&[0., 1.]));
        let given = shares(&some(&[10., 50., 200.]), Some(0.), Some(100.));
        assert_eq!(given, some(&[0.1, 0.5, 1.]));
        // Nothing to divide by, and numbers too large to draw.
        assert_eq!(shares(&some(&[0., 0.]), None, None), some(&[0., 0.]));
        assert_eq!(shares(&some(&[3.]), Some(9.), Some(9.)), some(&[0.]));
        let odd = shares(&[Some(f32::INFINITY), None, Some(4.)], None, None);
        assert_eq!(odd, [None, None, Some(1.)]);
        assert!(shares(&[], None, None).is_empty());
    }
}
