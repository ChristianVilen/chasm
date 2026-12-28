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

#[cfg(test)]
mod tests {
    use super::*;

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
