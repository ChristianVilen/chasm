//! What a model of device looks like, known before any of it runs.

use super::geometry::Shape;

/// The main screen of `model` with the device upright.
pub(super) fn shape(model: &str) -> Option<Shape> {
    let (width, height, density) = read::screen(model)?;
    Some(Shape {
        width,
        height,
        density,
    })
}

#[cfg(all(target_os = "macos", not(test)))]
use chasm_device_capture as read;

/// Models that look the same wherever the tests run.
#[cfg(any(not(target_os = "macos"), test))]
mod read {
    pub fn screen(model: &str) -> Option<(f32, f32, f32)> {
        match model {
            _ if !cfg!(test) => None,
            "iPhone 18" => Some((410., 890., 3.)),
            "iPad Air" => Some((820., 1180., 2.)),
            _ => None,
        }
    }
}
