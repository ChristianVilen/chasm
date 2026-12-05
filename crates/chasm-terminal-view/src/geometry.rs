//! Where grid cells are on screen.
//!
//! Cell pitch and the grid origin are whole device pixels, so every cell
//! edge, background, decoration and cursor lands on a device pixel at any
//! display scale, and column `n` starts at the same pixel in every row.

use gpui::{Bounds, Pixels, Point, Size, point, px, size};

/// Font measurements in logical pixels, before snapping to a display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    /// Advance of the primary font's `m`.
    pub advance: Pixels,
    pub line_height: Pixels,
    /// Distance from the top of a line to the baseline.
    pub baseline: Pixels,
    /// Distance from the baseline to the bottom of the font, positive.
    pub descent: Pixels,
    pub cap_height: Pixels,
}

/// The grid's placement in a window at one display scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellGeometry {
    pub scale_factor: f32,
    /// The area the grid is laid out in.
    pub bounds: Bounds<Pixels>,
    /// Whole cells that fit in `bounds`: `(cols, rows)`, at least one each.
    pub fit: (u16, u16),
    origin_dp: (f32, f32),
    cell_dp: (f32, f32),
    baseline_dp: f32,
    underline_dp: f32,
    strike_dp: f32,
    stroke_dp: f32,
}

impl CellGeometry {
    pub fn new(metrics: FontMetrics, bounds: Bounds<Pixels>, scale_factor: f32) -> Self {
        let s = scale_factor;
        let dp = |v: Pixels| (f32::from(v) * s).round();
        let cell_w = dp(metrics.advance).max(1.);
        let cell_h = dp(metrics.line_height).max(1.);
        let baseline = dp(metrics.baseline).clamp(1., cell_h);
        let stroke = (s * f32::from(metrics.line_height) / 16.).round().max(1.);
        // Underlines sit below the baseline, high enough for a curl (three
        // strokes) or a double line to stay inside the row.
        let underline = (baseline + (dp(metrics.descent) * 0.4).round().max(1.))
            .max(baseline)
            .min(cell_h - 3. * stroke);
        let strike = (baseline - (dp(metrics.cap_height) * 0.5).round()).max(0.);
        let fit = |len: Pixels, cell: f32| {
            ((f32::from(len) * s / cell).floor() as u32).clamp(1, u32::from(u16::MAX)) as u16
        };
        Self {
            scale_factor: s,
            bounds,
            fit: (
                fit(bounds.size.width, cell_w),
                fit(bounds.size.height, cell_h),
            ),
            origin_dp: (dp(bounds.origin.x), dp(bounds.origin.y)),
            cell_dp: (cell_w, cell_h),
            baseline_dp: baseline,
            underline_dp: underline,
            strike_dp: strike,
            stroke_dp: stroke,
        }
    }

    fn logical(&self, dp: f32) -> Pixels {
        px(dp / self.scale_factor)
    }

    /// The cell's size in device pixels, `(width, height)`.
    pub fn device_cell_size(&self) -> (u16, u16) {
        (self.cell_dp.0 as u16, self.cell_dp.1 as u16)
    }

    pub fn cell_size(&self) -> Size<Pixels> {
        size(self.logical(self.cell_dp.0), self.logical(self.cell_dp.1))
    }

    /// Top-left corner of the cell at `(col, row)`.
    pub fn cell_origin(&self, col: usize, row: usize) -> Point<Pixels> {
        point(self.col_x(col), self.row_y(row))
    }

    /// The left edge of column `col`.
    pub fn col_x(&self, col: usize) -> Pixels {
        self.logical(self.origin_dp.0 + col as f32 * self.cell_dp.0)
    }

    /// The top edge of row `row`.
    pub fn row_y(&self, row: usize) -> Pixels {
        self.logical(self.origin_dp.1 + row as f32 * self.cell_dp.1)
    }

    /// `cols` cells of row `row` starting at column `col`.
    pub fn cells_bounds(&self, col: usize, row: usize, cols: usize) -> Bounds<Pixels> {
        Bounds::from_corners(
            self.cell_origin(col, row),
            self.cell_origin(col + cols, row + 1),
        )
    }

    /// The baseline of row `row`.
    pub fn baseline_y(&self, row: usize) -> Pixels {
        self.logical(self.origin_dp.1 + row as f32 * self.cell_dp.1 + self.baseline_dp)
    }

    /// The top of the underline band of row `row`.
    pub fn underline_y(&self, row: usize) -> Pixels {
        self.logical(self.origin_dp.1 + row as f32 * self.cell_dp.1 + self.underline_dp)
    }

    /// The top of a strikethrough in row `row`.
    pub fn strike_y(&self, row: usize) -> Pixels {
        self.logical(self.origin_dp.1 + row as f32 * self.cell_dp.1 + self.strike_dp)
    }

    /// Thickness of underlines, strikethroughs and thin cursors.
    pub fn stroke(&self) -> Pixels {
        self.logical(self.stroke_dp)
    }

    /// The cell `(col, row)` under `position`, or `None` above or left of
    /// the grid. Positions past the last column or row give cells past it.
    pub fn cell_at(&self, position: Point<Pixels>) -> Option<(usize, usize)> {
        let x = f32::from(position.x) * self.scale_factor - self.origin_dp.0;
        let y = f32::from(position.y) * self.scale_factor - self.origin_dp.1;
        if x < 0. || y < 0. {
            return None;
        }
        // A painted edge, converted back to device pixels, can come out a
        // hair short of it.
        let cell = |v: f32, pitch: f32| ((v + 1e-3) / pitch).floor() as usize;
        Some((cell(x, self.cell_dp.0), cell(y, self.cell_dp.1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> FontMetrics {
        FontMetrics {
            advance: px(7.83),
            line_height: px(16.4),
            baseline: px(12.3),
            descent: px(3.1),
            cap_height: px(9.4),
        }
    }

    #[test]
    fn cell_edges_land_on_device_pixels_at_any_scale() {
        let bounds = Bounds::new(point(px(10.3), px(41.7)), size(px(800.), px(500.)));
        for scale in [1., 1.25, 1.5, 2., 3.] {
            let g = CellGeometry::new(metrics(), bounds, scale);
            let on_pixel = |v: Pixels| {
                let d = f32::from(v) * scale;
                (d - d.round()).abs() < 1e-3
            };
            for col in [0, 1, 79, 80, 500] {
                assert!(on_pixel(g.col_x(col)), "col {col} at scale {scale}");
                // Every column is the same width.
                let w = g.col_x(col + 1) - g.col_x(col);
                assert!((f32::from(w - g.cell_size().width)).abs() < 1e-3);
            }
            for row in [0, 1, 23, 200] {
                assert!(on_pixel(g.row_y(row)), "row {row} at scale {scale}");
                assert!(on_pixel(g.baseline_y(row)));
                assert!(on_pixel(g.underline_y(row)));
                assert!(g.underline_y(row) + g.stroke() * 3. <= g.row_y(row + 1) + px(1e-3));
            }
        }
    }

    #[test]
    fn hit_testing_uses_the_painted_edges() {
        let bounds = Bounds::new(point(px(10.3), px(41.7)), size(px(800.), px(500.)));
        for scale in [1., 1.25, 1.5, 1.75, 2., 3.] {
            let g = CellGeometry::new(metrics(), bounds, scale);
            let b = g.cells_bounds(7, 3, 2);
            assert_eq!(g.cell_at(b.origin), Some((7, 3)));
            assert_eq!(g.cell_at(b.origin - point(px(0.01), px(0.))), Some((6, 3)));
            assert_eq!(
                g.cell_at(b.bottom_right() - point(px(0.01), px(0.01))),
                Some((8, 3))
            );
            assert_eq!(g.cell_at(point(px(0.), px(100.))), None);
            for col in 0..200 {
                assert_eq!(g.cell_at(g.cell_origin(col, 5)), Some((col, 5)));
            }
            let (cols, rows) = g.fit;
            assert!(g.col_x(usize::from(cols)) <= bounds.right() + px(1.));
            assert!(g.row_y(usize::from(rows)) <= bounds.bottom() + px(1.));
        }
    }
}
