//! A layer that shows a device's pictures by itself.
//!
//! A picture drawn by the app's window waits for the main thread and for a
//! redraw of all else in the window, and goes on at whatever rate the window
//! is held to. A [`Glass`] draws each on a queue of its own as it comes, and
//! has it shown on the simulator's beat ([`crate::pace`]).

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQoS, DispatchQueue, DispatchQueueAttr, DispatchRetained, DispatchTime};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandEncoder as _, MTLCommandQueue, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLDrawable, MTLLoadAction, MTLPixelFormat, MTLPrimitiveType,
    MTLRenderCommandEncoder as _, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLStoreAction, MTLTexture,
};
use objc2_quartz_core::{CACurrentMediaTime, CAMetalDrawable as _, CAMetalLayer};

use crate::client::Frame;
use crate::clock::now_ns;
use crate::fit::Fit;
use crate::gpu::{function, library, planes, shader_error};
use crate::pace::Pacer;
use crate::picture::Picture;
use crate::simulator::Missing;

/// How soon to try again when the layer had nothing to draw into.
const AGAIN: Duration = Duration::from_millis(50);

/// A layer, and what draws a device's pictures into it. The layer goes
/// wherever its owner puts it; it is clear until the first picture is on.
pub struct Glass {
    layer: Retained<CAMetalLayer>,
    stage: Arc<Stage>,
}

// SAFETY: CAMetalLayer may be drawn into from any thread. Its place among
// other layers is changed only through `layer`, whose users are on the main
// thread as Core Animation asks of a layer in a window.
unsafe impl Send for Glass {}
// SAFETY: as above.
unsafe impl Sync for Glass {}

struct Stage {
    queue: DispatchRetained<DispatchQueue>,
    /// What is to be on the glass. Held only for a moment.
    wanted: Mutex<Wanted>,
    /// Held while drawing, by the queue alone.
    painter: Mutex<Painter>,
    /// When a picture last went on the glass, or 0. Apart from the painter,
    /// which may be waiting for the display while Metal tells of this.
    refreshed: AtomicU64,
}

#[derive(Clone, Default)]
struct Wanted {
    frame: Option<Frame>,
    /// The layer's size in the display's pixels.
    size: (u32, u32),
    /// Between two refreshes of the display, in nanoseconds.
    every: u64,
}

struct Painter {
    layer: Retained<CAMetalLayer>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    commands: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    pacer: Pacer,
    /// The picture drawn last, by its time, and the size it was drawn at.
    drawn: Option<(u64, (u32, u32))>,
}

// SAFETY: Metal's objects and the layer may be used from any thread, one at
// a time, which the mutex around it ensures.
unsafe impl Send for Painter {}

impl Glass {
    pub fn new() -> Result<Self, Missing> {
        let device = MTLCreateSystemDefaultDevice().ok_or(Missing::Gpu)?;
        let commands = device.newCommandQueue().ok_or(Missing::Gpu)?;
        let pipeline = pipeline(&device)?;
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setMaximumDrawableCount(3);
        let attributes = DispatchQueueAttr::with_qos_class(None, DispatchQoS::UserInteractive, 0);
        let painter = Painter {
            layer: layer.clone(),
            device,
            commands,
            pipeline,
            pacer: Pacer::default(),
            drawn: None,
        };
        let stage = Arc::new(Stage {
            queue: DispatchQueue::new("chasm.device-glass", Some(&attributes)),
            wanted: Mutex::default(),
            painter: Mutex::new(painter),
            refreshed: AtomicU64::new(0),
        });
        Ok(Self { layer, stage })
    }

    pub fn layer(&self) -> &CAMetalLayer {
        &self.layer
    }

    /// Shows `frame` from here on. May be called on any thread, and never
    /// waits for the display.
    pub fn show(&self, frame: Frame) {
        self.stage.wanted().frame = Some(frame);
        self.stage.draw_soon(Duration::ZERO);
    }

    /// The layer is `size` pixels of a display that refreshes every `every`
    /// nanoseconds.
    pub fn resize(&self, size: (u32, u32), every: u64) {
        let mut wanted = self.stage.wanted();
        let changed = wanted.size != size;
        (wanted.size, wanted.every) = (size, every);
        drop(wanted);
        if changed {
            self.stage.draw_soon(Duration::ZERO);
        }
    }
}

impl Stage {
    fn wanted(&self) -> MutexGuard<'_, Wanted> {
        self.wanted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn draw_soon(self: &Arc<Self>, delay: Duration) {
        let me = Arc::downgrade(self);
        let draw = move || {
            if let Some(stage) = me.upgrade() {
                autoreleasepool(|_| stage.draw());
            }
        };
        if delay.is_zero() {
            return self.queue.exec_async(draw);
        }
        let when = DispatchTime::try_from(delay).unwrap_or(DispatchTime::NOW);
        // Only a time too far ahead to represent is refused.
        let _ = self.queue.after(when, draw);
    }

    /// Draws the newest picture, unless it is on already.
    fn draw(self: &Arc<Self>) {
        let wanted = self.wanted().clone();
        let Some(frame) = wanted
            .frame
            .filter(|_| wanted.size.0 > 0 && wanted.size.1 > 0)
        else {
            return;
        };
        let mut painter = self.painter.lock().unwrap_or_else(PoisonError::into_inner);
        let this = Some((frame.received_ns, wanted.size));
        if painter.drawn == this {
            return;
        }
        // The same picture at another size is wanted at once.
        let fresh = painter.drawn.is_none_or(|(of, _)| of != frame.received_ns);
        let now = now_ns();
        let refreshed = self.refreshed.load(Ordering::Relaxed);
        if refreshed > 0 {
            painter.pacer.refreshed(refreshed, wanted.every);
        }
        let from = fresh.then(|| painter.pacer.show_at(frame.captured_ns, now));
        let told = told(Arc::downgrade(self));
        match painter.draw(&frame, wanted.size, from, told) {
            true => painter.drawn = this,
            false => {
                drop(painter);
                self.draw_soon(AGAIN);
            }
        }
    }
}

type Told = RcBlock<dyn Fn(NonNull<ProtocolObject<dyn MTLDrawable>>)>;

/// What Metal calls once the picture was on the glass.
fn told(stage: Weak<Stage>) -> Told {
    RcBlock::new(move |drawable: NonNull<ProtocolObject<dyn MTLDrawable>>| {
        let Some(stage) = stage.upgrade() else { return };
        // SAFETY: Metal passes the drawable it is done with.
        let at = unsafe { drawable.as_ref() }.presentedTime();
        // One that never went on has no time.
        if at > 0. {
            let at = from_media_time(at);
            stage.refreshed.store(at, Ordering::Relaxed);
        }
    })
}

impl Painter {
    /// False if there was nothing to draw into.
    fn draw(&mut self, frame: &Frame, size: (u32, u32), from: Option<u64>, told: Told) -> bool {
        let wide = CGSize::new(size.0.into(), size.1.into());
        if self.layer.drawableSize() != wide {
            self.layer.setDrawableSize(wide);
        }
        let Some(drawable) = self.layer.nextDrawable() else {
            return false;
        };
        let Some(buffer) = self.encode(&frame.picture, frame.luma_scale, &drawable.texture())
        else {
            return false;
        };
        let shown = ProtocolObject::from_ref(&*drawable);
        // SAFETY: Metal copies the block.
        unsafe { drawable.addPresentedHandler(RcBlock::as_ptr(&told)) };
        match from {
            Some(from) => buffer.presentDrawable_atTime(shown, to_media_time(from)),
            None => buffer.presentDrawable(shown),
        }
        buffer.commit();
        true
    }

    /// Commands that draw all of `picture` over all of `target`. They keep
    /// its surface in use until the GPU has read it.
    fn encode(
        &self,
        picture: &Picture,
        luma_scale: u32,
        target: &ProtocolObject<dyn MTLTexture>,
    ) -> Option<Retained<ProtocolObject<dyn MTLCommandBuffer>>> {
        let [lumas, chromas] = planes(&self.device, picture.buffer())?;
        let size = (target.width() as u32, target.height() as u32);
        let how = Fit::new(&lumas, luma_scale, size);
        let buffer = self.commands.commandBuffer()?;
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: a pass always has a first attachment, the vertex function
        // makes its three corners itself, and the fragment function takes
        // these two textures and a `Fit`.
        unsafe {
            let color = pass.colorAttachments().objectAtIndexedSubscript(0);
            color.setTexture(Some(target));
            color.setLoadAction(MTLLoadAction::DontCare);
            color.setStoreAction(MTLStoreAction::Store);
            let encoder = buffer.renderCommandEncoderWithDescriptor(&pass)?;
            encoder.setRenderPipelineState(&self.pipeline);
            encoder.setFragmentTexture_atIndex(Some(&lumas), 0);
            encoder.setFragmentTexture_atIndex(Some(&chromas), 1);
            let bytes = NonNull::from(&how).cast();
            encoder.setFragmentBytes_length_atIndex(bytes, size_of::<Fit>(), 0);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            encoder.endEncoding();
        }
        Some(buffer)
    }
}

fn pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, Missing> {
    let library = library(device).map_err(shader_error)?;
    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setVertexFunction(Some(&*function(&library, "glass_corner")?));
    descriptor.setFragmentFunction(Some(&*function(&library, "glass_pixel")?));
    // SAFETY: a pipeline always has a first attachment.
    let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .map_err(shader_error)
}

/// Core Animation's clock stops while the Mac sleeps, the capture clock
/// doesn't, so they are compared anew each time.
fn from_media_time(seconds: f64) -> u64 {
    now_ns().saturating_add_signed(((seconds - CACurrentMediaTime()) * 1e9) as i64)
}

fn to_media_time(ns: u64) -> f64 {
    CACurrentMediaTime() + (ns as i64 - now_ns() as i64) as f64 / 1e9
}

#[cfg(test)]
mod tests {
    use objc2_metal::{MTLOrigin, MTLRegion, MTLSize, MTLTextureDescriptor, MTLTextureUsage};

    use super::*;
    use crate::fit::Fitter;
    use crate::fit::tests::picture;

    /// What the layer has of `picture` where it is `size`, as BGRA.
    fn painted(picture: &Picture, luma_scale: u32, (width, height): (u32, u32)) -> Vec<[u8; 4]> {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        let painter = Painter {
            layer: CAMetalLayer::new(),
            commands: device.newCommandQueue().unwrap(),
            pipeline: pipeline(&device).unwrap(),
            device: device.clone(),
            pacer: Pacer::default(),
            drawn: None,
        };
        let (width, height) = (width as usize, height as usize);
        let mut bgra = vec![[0; 4]; width * height];
        // SAFETY: plain values, and a buffer as large as the texture.
        unsafe {
            let descriptor =
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::BGRA8Unorm,
                    width,
                    height,
                    false,
                );
            descriptor.setUsage(MTLTextureUsage::RenderTarget);
            let target = device.newTextureWithDescriptor(&descriptor).unwrap();
            let buffer = painter.encode(picture, luma_scale, &target).unwrap();
            buffer.commit();
            buffer.waitUntilCompleted();
            target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(bgra.as_mut_ptr()).unwrap().cast(),
                width * 4,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width,
                        height,
                        depth: 1,
                    },
                },
                0,
            );
        }
        bgra
    }

    #[test]
    fn a_picture_fills_the_layer_in_its_own_colours() {
        let [left, right] = [[200, 60, 120], [10, 250, 30]];
        let picture = picture(2, (8, 8), |x, _| if x < 4 { left } else { right });
        // Smaller than it, its own size and larger.
        for side in [4, 8, 14] {
            let got = painted(&picture, 2, (side, side));
            for (x, y, [r, g, b]) in [
                (0, 0, left),
                (0, side - 1, left),
                (side - 1, 0, right),
                (side - 1, side - 1, right),
            ] {
                let got = got[(y * side + x) as usize];
                let near = (got.iter().zip([b, g, r, 255])).all(|(a, b)| a.abs_diff(b) <= 1);
                assert!(near, "{x},{y} of {side}: {got:?}, not {:?}", [b, g, r]);
            }
        }
    }

    #[test]
    fn the_layer_has_what_the_window_draws() {
        let of = |x: u32, y: u32| {
            [
                (x * 7 % 256) as u8,
                (y * 5 % 256) as u8,
                (x * y % 256) as u8,
            ]
        };
        for luma_scale in [1, 2] {
            let picture = picture(luma_scale, (132, 286), of);
            let size = (46, 100);
            let fitted = Fitter::new().unwrap().fit(&picture, luma_scale, 1, size);
            let window = painted(&fitted.unwrap(), 2, size);
            let layer = painted(&picture, luma_scale, size);
            let apart = (window.iter().flatten()).zip(layer.iter().flatten());
            // The window's went through eight bits once more.
            assert!(apart.map(|(a, b)| a.abs_diff(*b)).max().unwrap() <= 2);
        }
    }
}
