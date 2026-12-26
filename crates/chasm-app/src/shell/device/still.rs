//! The device's picture held still, and the pixels of a part of it.

use gpui::{Bounds, Pixels, Window};
use image::RgbImage;

use super::fitting::Fitting;

/// A picture the device's shim gave. Its memory is the shim's, which leaves
/// it alone for as long as this is kept.
#[derive(Clone)]
pub(super) struct Still {
    pub width: u32,
    pub height: u32,
    #[cfg(target_os = "macos")]
    pub frame: Option<chasm_device_capture::Frame>,
}

impl Still {
    /// Which screen it is of, and how the interface was turned on it.
    pub fn turned(&self) -> Option<(u32, chasm_device_capture::Orientation)> {
        #[cfg(target_os = "macos")]
        return (self.frame.as_ref()).map(|frame| (frame.screen, frame.orientation));
        #[cfg(not(target_os = "macos"))]
        None
    }

    pub fn paint(&self, bounds: Bounds<Pixels>, fitting: &Fitting, window: &mut Window) {
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            fitting.paint(
                &frame.picture,
                frame.luma_scale,
                frame.received_ns,
                bounds,
                window,
            );
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (bounds, fitting, window);
    }

    /// Whether there is anything but black in the middle, where iOS has all
    /// it shows while it starts.
    pub fn shows_something(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            const ACROSS: u32 = 240;
            let across = ACROSS.min(self.width).min(self.height);
            let (left, top) = ((self.width - across) / 2, (self.height - across) / 2);
            let middle = frame.rgb([left, top, across, across]);
            // What can't be read is shown.
            return middle.is_none_or(|rgb| rgb.iter().any(|&v| v > 40));
        }
        true
    }

    /// Whether the picture is black, by some lines across it.
    pub fn is_black(&self) -> bool {
        (1..10).all(|tenth| {
            let line = self.crop([0, self.height / 10 * tenth, self.width, 2]);
            line.is_some_and(|line| line.iter().all(|&v| v < 16))
        })
    }

    /// The pixels of the area from `left`, `top`, as far as it is in the
    /// picture.
    pub fn crop(&self, [left, top, width, height]: [u32; 4]) -> Option<RgbImage> {
        let width = width.min(self.width.checked_sub(left)?);
        let height = height.min(self.height.checked_sub(top)?);
        if width == 0 || height == 0 {
            return None;
        }
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            return RgbImage::from_raw(width, height, frame.rgb([left, top, width, height])?);
        }
        cfg!(test).then(|| RgbImage::new(width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_ends_with_the_picture() {
        let still = Still {
            width: 100,
            height: 50,
            #[cfg(target_os = "macos")]
            frame: None,
        };
        let size = |area| still.crop(area).map(|c| c.dimensions());
        assert_eq!(size([90, 40, 30, 30]), Some((10, 10)));
        assert_eq!(size([100, 0, 5, 5]), None);
        assert_eq!(size([200, 0, 5, 5]), None);
    }
}
