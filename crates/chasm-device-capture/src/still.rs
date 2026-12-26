//! One picture of the screen, kept exactly.

use std::sync::Arc;

use objc2_io_surface::IOSurfaceLockOptions;

use crate::geometry::Geometry;
use crate::gpu::Canvas;
use crate::wire::ScreenState;

/// A still of the screen as the device drew it: the framebuffer's own pixels,
/// upright. Unlike `simctl io screenshot`, it has the Dynamic Island.
#[derive(Clone, Debug)]
pub struct Still {
    /// An sRGB PNG without transparency.
    pub png: Vec<u8>,
    pub geometry: Geometry,
    /// When the screen changed to this, on the capture clock.
    pub captured_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StillError {
    #[error("the device has no picture to take ({0:?})")]
    NoPicture(ScreenState),
    #[error("the PNG couldn't be written: {0}")]
    Png(String),
}

/// The pixels of a still that was just drawn.
pub struct Drawn {
    pub canvas: Arc<Canvas>,
    pub geometry: Geometry,
    pub captured_ns: u64,
}

impl Drawn {
    pub fn encode(self) -> Result<Still, StillError> {
        let Geometry { width, height, .. } = self.geometry;
        let mut png = Vec::new();
        let failed = |error: png::EncodingError| StillError::Png(error.to_string());
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(failed)?;
        writer.write_image_data(&self.rgb()?).map_err(failed)?;
        writer.finish().map_err(failed)?;
        Ok(Still {
            png,
            geometry: self.geometry,
            captured_ns: self.captured_ns,
        })
    }

    fn rgb(&self) -> Result<Vec<u8>, StillError> {
        let surface = &self.canvas.surface;
        let (width, height) = (surface.width(), surface.height());
        let mut rgb = Vec::with_capacity(width * height * 3);
        let options = IOSurfaceLockOptions::ReadOnly;
        // SAFETY: the surface is locked while its rows are read, and each row
        // is inside it.
        unsafe {
            let status = surface.lock(options, std::ptr::null_mut());
            if status != 0 {
                return Err(StillError::Png(format!("IOSurfaceLock status {status}")));
            }
            let (base, stride) = (surface.base_address(), surface.bytes_per_row());
            for y in 0..height {
                let row = base.as_ptr().cast::<u8>().add(y * stride);
                let row = std::slice::from_raw_parts(row, width * 4);
                rgb.extend(
                    row.as_chunks::<4>()
                        .0
                        .iter()
                        .flat_map(|p| [p[2], p[1], p[0]]),
                );
            }
            surface.unlock(options, std::ptr::null_mut());
        }
        Ok(rgb)
    }
}
