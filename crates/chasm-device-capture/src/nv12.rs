//! Pixels out of full-range NV12 of BT.601, which `convert.metal` makes and
//! recordings are decoded to.

/// A plane's bytes, and how many there are from one row to the next.
pub struct Plane<'a> {
    pub bytes: &'a [u8],
    pub stride: usize,
}

impl<'a> Plane<'a> {
    fn row(&self, y: usize) -> Option<&'a [u8]> {
        self.bytes.get(y * self.stride..(y + 1) * self.stride)
    }
}

/// The pixels of the area `width` by `height` from `left`, `top` as sRGB,
/// three bytes each, row by row. The luma has `luma_scale` samples to a pixel
/// each way. `None` if the planes end before the area does.
pub fn rgb(
    [luma, chroma]: [Plane<'_>; 2],
    [left, top, width, height]: [u32; 4],
    luma_scale: u32,
) -> Option<Vec<u8>> {
    let [left, top, width, height, scale] =
        [left, top, width, height, luma_scale].map(|v| v as usize);
    let mut rgb = Vec::with_capacity(width * height * 3);
    for y in (top..top + height).map(|y| y * scale) {
        let (luma, chroma) = (luma.row(y)?, chroma.row(y / 2)?);
        for x in (left..left + width).map(|x| x * scale) {
            let [cb, cr] = *chroma.get(x / 2 * 2..x / 2 * 2 + 2)? else {
                return None;
            };
            rgb.extend(to_rgb(*luma.get(x)?, cb, cr));
        }
    }
    Some(rgb)
}

/// A picture of `width` by `height` pixels made `to` pixels wide and high, in
/// [`rgb`]'s format. Each pixel is the mean of a few spread over what it
/// stands for, so that a small picture costs little however large the whole
/// is.
pub fn rgb_scaled([luma, chroma]: [Plane<'_>; 2], from: [u32; 2], to: [u32; 2]) -> Option<Vec<u8>> {
    /// How many each way.
    const SPREAD: usize = 4;
    let [from, to] = [from, to].map(|side| side.map(|v| v as usize));
    let mut rgb = Vec::with_capacity(to[0] * to[1] * 3);
    // The middles of equal parts of what the pixel stands for.
    let spread = |along: usize, at: usize| {
        (0..SPREAD)
            .map(move |n| ((at * SPREAD + n) * 2 + 1) * from[along] / (to[along] * SPREAD * 2))
    };
    for y in 0..to[1] {
        let mut rows = [(&[][..], &[][..]); SPREAD];
        for (row, y) in rows.iter_mut().zip(spread(1, y)) {
            *row = (luma.row(y)?, chroma.row(y / 2)?);
        }
        for x in 0..to[0] {
            let mut sum = [0; 3];
            for (luma, chroma) in rows {
                for x in spread(0, x) {
                    let at = x / 2 * 2;
                    let of = [*luma.get(x)?, *chroma.get(at)?, *chroma.get(at + 1)?];
                    sum = std::array::from_fn(|n| sum[n] + usize::from(of[n]));
                }
            }
            let count = SPREAD * SPREAD;
            let [y, cb, cr] = sum.map(|sum| ((sum + count / 2) / count) as u8);
            rgb.extend(to_rgb(y, cb, cr));
        }
    }
    Some(rgb)
}

/// The inverse of `convert.metal`, whose chroma is centred between 127 and
/// 128.
fn to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    // In 65536ths, the chroma in halves.
    let y = i32::from(y) << 16;
    let [cb, cr] = [cb, cr].map(|v| i32::from(v) * 2 - 255);
    [
        y + 45_941 * cr,
        y - 11_277 * cb - 23_401 * cr,
        y + 58_065 * cb,
    ]
    .map(|v| ((v + (1 << 15)) >> 16).clamp(0, 255) as u8)
}

/// Something to draw over a movie, from `left`, `top` of its picture.
pub struct Patch {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    /// sRGB with its alpha multiplied in, four bytes to a pixel, row by row.
    pub rgba: Vec<u8>,
}

impl Patch {
    /// The pixel at `x`, `y` of the picture.
    fn at(&self, x: usize, y: usize) -> Option<[f32; 4]> {
        let x = x.checked_sub(self.left as usize)?;
        let y = y.checked_sub(self.top as usize)?;
        if x >= self.width as usize {
            return None;
        }
        let at = (y * self.width as usize + x) * 4;
        let pixel = self.rgba.get(at..at + 4)?;
        (pixel[3] > 0).then(|| std::array::from_fn(|n| f32::from(pixel[n])))
    }
}

/// Draws `patch` over a picture `width` by `height` in [`rgb`]'s format, each
/// plane with its stride. What lies outside of the picture is left out.
pub fn draw(
    [(luma, luma_stride), (chroma, chroma_stride)]: [(&mut [u8], usize); 2],
    (width, height): (usize, usize),
    patch: &Patch,
) {
    let bright = |[r, g, b, _]: [f32; 4]| 0.299 * r + 0.587 * g + 0.114 * b;
    let over = |under: &mut u8, alpha: f32, ink: f32| {
        *under = (f32::from(*under) * (1. - alpha / 255.) + ink).round() as u8;
    };
    let (left, top) = (patch.left as usize, patch.top as usize);
    let right = (left + patch.width as usize).min(width);
    let bottom = (top + patch.height as usize).min(height);
    if left >= right || top >= bottom {
        return;
    }
    for y in top..bottom {
        for x in left..right {
            if let Some(pixel) = patch.at(x, y) {
                over(&mut luma[y * luma_stride + x], pixel[3], bright(pixel));
            }
        }
    }
    // Four pixels share their colour.
    for y in top / 2..bottom.div_ceil(2) {
        for x in left / 2..right.div_ceil(2) {
            let mut sum = [0.; 4];
            for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(a, b)| (x * 2 + a, y * 2 + b)) {
                let pixel = patch.at(x, y).unwrap_or_default();
                sum = std::array::from_fn(|n| sum[n] + pixel[n] / 4.);
            }
            let [r, _, b, alpha] = sum;
            if alpha == 0. {
                continue;
            }
            let (grey, luma) = (alpha * 0.5, bright(sum));
            let at = y * chroma_stride + x * 2;
            over(&mut chroma[at], alpha, grey + (b - luma) / 1.772);
            over(&mut chroma[at + 1], alpha, grey + (r - luma) / 1.402);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_is_drawn_where_it_is_in_its_own_colours() {
        const SIZE: (usize, usize) = (8, 6);
        const STRIDE: usize = 10;
        let (mut luma, mut chroma) = (vec![0; STRIDE * 6], vec![128; STRIDE * 3]);
        // It goes over the right edge.
        let patch = Patch {
            left: 4,
            top: 2,
            width: 6,
            height: 2,
            rgba: [[0, 122, 255, 255]; 12].concat(),
        };
        draw([(&mut luma, STRIDE), (&mut chroma, STRIDE)], SIZE, &patch);
        let plane = |bytes| Plane {
            bytes,
            stride: STRIDE,
        };
        let pixels = rgb([plane(&luma), plane(&chroma)], [0, 0, 8, 6], 1).unwrap();
        for (n, is) in pixels.as_chunks::<3>().0.iter().enumerate() {
            let (x, y) = (n % 8, n / 8);
            let was = match x >= 4 && (2..4).contains(&y) {
                true => [0, 122, 255],
                false => [0, 0, 0],
            };
            let near = was
                .iter()
                .zip(is)
                .all(|(a, b): (&u8, _)| a.abs_diff(*b) <= 2);
            assert!(near, "{x} {y}: {is:?}");
        }
        assert!(luma.chunks(STRIDE).all(|row| row[8..] == [0, 0]));

        // Half of white over black is grey.
        let half = Patch {
            left: 0,
            top: 0,
            width: 2,
            height: 2,
            rgba: vec![128; 16],
        };
        draw([(&mut luma, STRIDE), (&mut chroma, STRIDE)], SIZE, &half);
        assert_eq!(luma[0], 128);
        assert!(chroma[0].abs_diff(128) <= 1);
    }

    /// What `convert.metal` makes of a colour.
    fn converted([r, g, b]: [u8; 3]) -> [u8; 3] {
        let [r, g, b] = [r, g, b].map(f32::from);
        let luma = 0.299 * r + 0.587 * g + 0.114 * b;
        let (cb, cr) = ((b - luma) / 1.772 + 127.5, (r - luma) / 1.402 + 127.5);
        [luma, cb, cr].map(|v| v.round().clamp(0., 255.) as u8)
    }

    #[test]
    fn colours_come_back_from_the_shaders_format() {
        for color in [
            [0, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
            [0, 122, 255],
            [200, 30, 60],
        ] {
            let [y, cb, cr] = converted(color);
            let back = to_rgb(y, cb, cr);
            for (was, is) in color.iter().zip(back) {
                assert!(was.abs_diff(is) <= 2, "{color:?} as {back:?}");
            }
        }
    }

    #[test]
    fn an_area_is_read_from_where_it_is_whatever_the_luma_s_scale() {
        const SIZE: [usize; 2] = [8, 6];
        // Two pixels across and down are of one colour, as they share their
        // chroma where the luma isn't doubled.
        let color = |x: usize, y: usize| [40 * (x / 2) as u8, 60 * (y / 2) as u8, 100];
        for scale in [1, 2] {
            // Rows are longer than the picture is wide.
            let stride = SIZE[0] * scale + 6;
            let rows = SIZE[1] * scale;
            let (mut luma, mut chroma) = (vec![0; stride * rows], vec![0; stride * rows / 2]);
            for (y, x) in (0..rows).flat_map(|y| (0..SIZE[0] * scale).map(move |x| (y, x))) {
                let [l, cb, cr] = converted(color(x / scale, y / scale));
                luma[y * stride + x] = l;
                chroma[y / 2 * stride + x / 2 * 2..][..2].copy_from_slice(&[cb, cr]);
            }
            let read = |area| {
                let plane = |bytes| Plane { bytes, stride };
                rgb([plane(&luma), plane(&chroma)], area, scale as u32)
            };
            let pixels = read([3, 1, 5, 4]).expect("pixels");
            assert_eq!(pixels.len(), 5 * 4 * 3);
            for (i, is) in pixels.as_chunks::<3>().0.iter().enumerate() {
                let was = color(3 + i % 5, 1 + i / 5);
                let near = was.iter().zip(is).all(|(a, b)| a.abs_diff(*b) <= 2);
                assert!(near, "{scale}: {i} is {is:?} and was {was:?}");
            }
            assert_eq!(read([0, 5, 1, 2]), None);
        }
    }

    #[test]
    fn a_small_picture_has_the_colours_of_the_whole_where_they_are() {
        const SIZE: [usize; 2] = [40, 60];
        const STRIDE: usize = 48;
        // The left half blue, the right one in stripes of black and white.
        let color = |x: usize| match (x < 20, x % 2) {
            (true, _) => [0, 122, 255],
            (false, 0) => [0, 0, 0],
            (false, _) => [255, 255, 255],
        };
        let (mut luma, mut chroma) = (vec![0; STRIDE * 60], vec![0; STRIDE * 30]);
        for (y, x) in (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (y, x))) {
            let [l, cb, cr] = converted(color(x));
            luma[y * STRIDE + x] = l;
            chroma[y / 2 * STRIDE + x / 2 * 2..][..2].copy_from_slice(&[cb, cr]);
        }
        let scaled = |to| {
            let plane = |bytes| Plane {
                bytes,
                stride: STRIDE,
            };
            rgb_scaled([plane(&luma), plane(&chroma)], [40, 60], to)
        };
        let small = scaled([4, 6]).expect("pixels");
        assert_eq!(small.len(), 4 * 6 * 3);
        for (n, is) in small.as_chunks::<3>().0.iter().enumerate() {
            let was = if n % 4 < 2 { [0, 122, 255] } else { [128; 3] };
            let near = was
                .iter()
                .zip(is)
                .all(|(a, b): (&u8, _)| a.abs_diff(*b) <= 33);
            assert!(near, "{n} is {is:?} and was {was:?}");
        }
        // No smaller than it is, each pixel is its own.
        let same = scaled([40, 60]).expect("pixels");
        assert!(
            same[..3]
                .iter()
                .zip([0, 122, 255])
                .all(|(a, b)| a.abs_diff(b) <= 2)
        );
        assert!(same[21 * 3..][..3].iter().all(|v| *v >= 253));
    }
}
