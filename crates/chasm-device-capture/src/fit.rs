//! Pictures as large as they are shown.
//!
//! A device's screen has three pixels where the pane has one, or more. What
//! only samples the picture there loses its thin lines, so it is made smaller
//! first, by the same shader that draws it onto a layer.

use std::ptr::NonNull;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder as _, MTLCommandQueue,
    MTLComputeCommandEncoder as _, MTLComputePipelineState, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLSize, MTLTexture,
};

use crate::gpu::{Canvas, Layout, Size, canvas, function, library, planes, shader_error};
use crate::picture::Picture;
use crate::simulator::Missing;

/// As many as a window may still be drawing with, and one to draw into.
const SLOTS: usize = 6;

/// `struct Fit` of convert.metal.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Fit {
    ratio: [f32; 2],
    luma_scale: u32,
    /// The shader's is as long as two of its vectors.
    _rest: u32,
}

impl Fit {
    /// How the picture whose luma is `lumas` fills `size` pixels.
    pub fn new(lumas: &ProtocolObject<dyn MTLTexture>, luma_scale: u32, size: Size) -> Self {
        let ratio = |from: usize, to: u32| from as f32 / luma_scale as f32 / to.max(1) as f32;
        Self {
            ratio: [ratio(lumas.width(), size.0), ratio(lumas.height(), size.1)],
            luma_scale,
            _rest: 0,
        }
    }
}

/// Makes pictures smaller, for one who draws them.
pub struct Fitter {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    commands: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    /// Of one size, drawn into in turn.
    canvases: Vec<Canvas>,
    size: Size,
    /// What was made last, and of which picture.
    last: Option<(u64, Picture)>,
}

impl Fitter {
    pub fn new() -> Result<Self, Missing> {
        let device = MTLCreateSystemDefaultDevice().ok_or(Missing::Gpu)?;
        let commands = device.newCommandQueue().ok_or(Missing::Gpu)?;
        let library = library(&device).map_err(shader_error)?;
        let pipeline = device
            .newComputePipelineStateWithFunction_error(&*function(&library, "fit")?)
            .map_err(shader_error)?;
        Ok(Self {
            device,
            commands,
            pipeline,
            canvases: Vec::new(),
            size: (0, 0),
            last: None,
        })
    }

    /// `picture` made as small as `size`, with two luma samples to a pixel.
    /// It has `luma_scale` itself, and `id` tells it from others. `None` if
    /// it isn't larger than that, or can't be made smaller now: then it is
    /// drawn as it is. Waits for the GPU, for a picture is drawn with no
    /// regard to whether it is finished.
    pub fn fit(
        &mut self,
        picture: &Picture,
        luma_scale: u32,
        id: u64,
        size: Size,
    ) -> Option<Picture> {
        if self.size != size {
            self.canvases.clear();
            self.last = None;
            self.size = size;
        }
        if let Some((_, last)) = self.last.as_ref().filter(|(of, _)| *of == id) {
            return Some(last.clone());
        }
        let made = autoreleasepool(|_| self.make(picture, luma_scale, size))?;
        self.last = Some((id, made.clone()));
        Some(made)
    }

    fn make(&mut self, picture: &Picture, luma_scale: u32, size: Size) -> Option<Picture> {
        let [lumas, chromas] = planes(&self.device, picture.buffer())?;
        let how = Fit::new(&lumas, luma_scale, size);
        if size.0 == 0 || size.1 == 0 || how.ratio.iter().all(|ratio| *ratio <= 1.) {
            return None;
        }
        let free = match self.canvases.iter().position(|canvas| !canvas.in_use()) {
            Some(free) => free,
            None if self.canvases.len() < SLOTS => {
                let layout = Layout::Nv12 { luma_scale: 2 };
                self.canvases.push(canvas(&self.device, layout, size)?);
                self.canvases.len() - 1
            }
            None => return None,
        };
        let canvas = &self.canvases[free];
        let buffer = self.commands.commandBuffer()?;
        let encoder = buffer.computeCommandEncoder()?;
        encoder.setComputePipelineState(&self.pipeline);
        // SAFETY: the textures and the parameters the shader declares.
        unsafe {
            let textures = [&lumas, &chromas].into_iter().chain(canvas.planes());
            for (index, texture) in textures.enumerate() {
                encoder.setTexture_atIndex(Some(texture), index);
            }
            let bytes = NonNull::from(&how).cast();
            encoder.setBytes_length_atIndex(bytes, size_of::<Fit>(), 0);
        }
        let grid = |width, height| MTLSize {
            width,
            height,
            depth: 1,
        };
        encoder.dispatchThreads_threadsPerThreadgroup(
            grid(size.0 as usize, size.1 as usize),
            grid(16, 16),
        );
        encoder.endEncoding();
        buffer.commit();
        buffer.waitUntilCompleted();
        (buffer.status() == MTLCommandBufferStatus::Completed)
            .then(|| canvas.pixel_buffer().map(Picture::new))?
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use objc2_io_surface::IOSurfaceLockOptions;

    use super::*;

    /// A picture of `size` with the colours that `of` gives its pixels, in
    /// luma and chroma as the capture's shader makes them.
    pub fn picture(luma_scale: u32, size: Size, of: impl Fn(u32, u32) -> [u8; 3]) -> Picture {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        let canvas = canvas(&device, Layout::Nv12 { luma_scale }, size).unwrap();
        let surface = &canvas.surface;
        // SAFETY: the surface is locked while its planes are written, within
        // their rows.
        unsafe {
            surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
            for plane in 0..2 {
                let base = surface.base_address_of_plane(plane).as_ptr().cast::<u8>();
                let stride = surface.bytes_per_row_of_plane(plane);
                let (rows, step) = (surface.height_of_plane(plane), plane + 1);
                let columns = surface.width_of_plane(plane);
                for (y, x) in (0..rows).flat_map(|y| (0..columns).map(move |x| (y, x))) {
                    let at = |n: usize, all: usize, side: u32| (n * side as usize / all) as u32;
                    let colour = of(at(x, columns, size.0), at(y, rows, size.1));
                    let [r, g, b] = colour.map(|v| f32::from(v) / 255.);
                    let luma = 0.299 * r + 0.587 * g + 0.114 * b;
                    let chroma = [(b - luma) / 1.772 + 0.5, (r - luma) / 1.402 + 0.5];
                    let samples: &[f32] = if plane == 0 { &[luma] } else { &chroma };
                    for (n, sample) in samples.iter().enumerate() {
                        *base.add(y * stride + x * step + n) = (sample * 255.).round() as u8;
                    }
                }
            }
            surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
        }
        Picture::new(canvas.pixel_buffer().unwrap())
    }

    #[test]
    fn thin_lines_are_all_as_strong_as_each_other() {
        const APART: u32 = 24;
        let size = (APART * 20, 40);
        for luma_scale in [1, 2] {
            let lines = |x: u32, _| [if x % APART == APART / 2 { 255 } else { 0 }; 3];
            let picture = picture(luma_scale, size, lines);
            for across in [185, 153, 131, 120] {
                let ratio = size.0 as f32 / across as f32;
                let mut fitter = Fitter::new().unwrap();
                let small = fitter.fit(&picture, luma_scale, 1, (across, 12)).unwrap();
                let row = small.rgb([0, 6, across, 1], 2).unwrap();
                for line in 0..20 {
                    // Each is somewhere in what its part of the picture became.
                    let part = |n: u32| (n as f32 * APART as f32 / ratio).round() as usize;
                    // Green, as rounded chroma makes black no brighter there.
                    let strength: u32 = (part(line)..part(line + 1))
                        .map(|x| u32::from(row[x * 3 + 1]))
                        .sum();
                    let want = 255. / ratio;
                    assert!(
                        (strength as f32 - want).abs() <= 3.,
                        "line {line} of {across}, {luma_scale}: {strength}, not {want}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_picture_that_is_no_larger_stays_as_it_is() {
        let picture = picture(2, (60, 80), |x, _| [x as u8; 3]);
        let mut fitter = Fitter::new().unwrap();
        for size in [(60, 80), (90, 120), (0, 0)] {
            assert!(fitter.fit(&picture, 2, 1, size).is_none(), "{size:?}");
        }
    }

    #[test]
    fn a_picture_in_use_is_not_drawn_over() {
        let mut fitter = Fitter::new().unwrap();
        let grey = |v: u8| picture(2, (60, 80), move |_, _| [v; 3]);
        let mut made = |v: u8| fitter.fit(&grey(v), 2, v.into(), (20, 30));
        let first = made(50).unwrap();
        let pixel = || first.rgb([0, 0, 1, 1], 2).unwrap();
        let before = pixel();
        for v in 51..80 {
            made(v).unwrap();
        }
        assert_eq!(pixel(), before);
    }

    /// How long the GPU takes for a phone's screen.
    #[test]
    #[ignore = "it measures"]
    fn cost() {
        let picture = picture(2, (1206, 2622), |x, y| [x as u8, y as u8, 9]);
        for size in [(804, 1748), (603, 1311), (402, 874), (302, 656)] {
            let mut fitter = Fitter::new().unwrap();
            let mut took: Vec<_> = (0..100)
                .map(|id| {
                    let start = std::time::Instant::now();
                    fitter.fit(&picture, 2, id, size).unwrap();
                    start.elapsed().as_micros()
                })
                .collect();
            took.sort_unstable();
            println!("fit {size:?}: median {} us, 95% {} us", took[50], took[95]);
        }
    }
}
