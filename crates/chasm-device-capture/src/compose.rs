//! Drawing over a film's pictures, on the GPU: each is some three million
//! pixels, and a video has thousands of them.

use std::ptr::NonNull;
use std::sync::Arc;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder as _, MTLCommandQueue,
    MTLComputeCommandEncoder as _, MTLComputePipelineState, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLTexture, MTLTextureDescriptor,
};

use crate::gpu::{Canvas, Layout, Size, Texture, canvas, function, library, planes, shader_error};
use crate::nv12::Patch;
use crate::picture::Picture;
use crate::simulator::Missing;

/// The patches that the shader takes at once.
const PATCHES: usize = 4;

/// `struct Compose` of convert.metal.
#[repr(C)]
struct Compose {
    origin: [f32; 2],
    extent: [f32; 2],
    ratio: [f32; 2],
    count: u32,
    /// The shader's places begin at a multiple of their own size.
    _rest: u32,
    places: [[u32; 2]; PATCHES],
}

/// Makes a movie's pictures.
pub struct Composer {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    commands: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    size: Size,
    /// The black rows below the films.
    room: u32,
    canvases: Vec<Canvas>,
    /// The patches drawn last. Most are drawn again.
    patches: Vec<(Arc<Patch>, Texture)>,
}

/// A picture that the GPU may still be at.
pub struct Composing {
    commands: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    picture: CFRetained<CVPixelBuffer>,
    /// Else the decoder may draw the next one into it, which its textures
    /// don't keep it from.
    _film: Picture,
}

impl Composing {
    /// The picture, once it is whole.
    pub fn finished(self) -> Option<CFRetained<CVPixelBuffer>> {
        self.commands.waitUntilCompleted();
        (self.commands.status() == MTLCommandBufferStatus::Completed).then_some(self.picture)
    }
}

impl Composer {
    pub fn new(size: Size, room: u32) -> Result<Self, Missing> {
        let device = MTLCreateSystemDefaultDevice().ok_or(Missing::Gpu)?;
        let commands = device.newCommandQueue().ok_or(Missing::Gpu)?;
        let library = library(&device).map_err(shader_error)?;
        let pipeline = device
            .newComputePipelineStateWithFunction_error(&*function(&library, "compose")?)
            .map_err(shader_error)?;
        Ok(Self {
            device,
            commands,
            pipeline,
            size,
            room,
            canvases: Vec::new(),
            patches: Vec::new(),
        })
    }

    /// `film` as large as it fits above the room, on black, with the patches
    /// over it. No more than [`PATCHES`] of them.
    pub fn compose(&mut self, film: &Picture, patches: &[Arc<Patch>]) -> Option<Composing> {
        autoreleasepool(|_| {
            self.take_in(patches)?;
            self.draw(film)
        })
    }

    fn take_in(&mut self, patches: &[Arc<Patch>]) -> Option<()> {
        if patches.len() > PATCHES {
            return None;
        }
        let mut before = std::mem::take(&mut self.patches);
        for patch in patches {
            let known = before.iter().position(|(p, _)| Arc::ptr_eq(p, patch));
            self.patches.push(match known {
                Some(known) => before.swap_remove(known),
                None => (patch.clone(), self.texture(patch)?),
            });
        }
        Some(())
    }

    fn texture(&self, patch: &Patch) -> Option<Texture> {
        let (width, height) = (patch.width as usize, patch.height as usize);
        if width == 0 || height == 0 || patch.rgba.len() != width * height * 4 {
            return None;
        }
        // SAFETY: a texture of the patch's size, which its bytes fill.
        unsafe {
            let how =
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm,
                    width,
                    height,
                    false,
                );
            let texture = self.device.newTextureWithDescriptor(&how)?;
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: threads(width, height),
            };
            let bytes = NonNull::from(&patch.rgba[..]).cast();
            texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, width * 4);
            Some(texture)
        }
    }

    fn draw(&mut self, film: &Picture) -> Option<Composing> {
        let [lumas, chromas] = planes(&self.device, film.buffer())?;
        let from = [lumas.width() as f32, lumas.height() as f32];
        let area = [self.size.0 as f32, (self.size.1 - self.room) as f32];
        let scale = (area[0] / from[0]).min(area[1] / from[1]);
        let extent = from.map(|side| side * scale);
        let mut places = [[0; 2]; PATCHES];
        for (place, (patch, _)) in places.iter_mut().zip(&self.patches) {
            *place = [patch.left, patch.top];
        }
        let how = Compose {
            origin: [(area[0] - extent[0]) / 2., (area[1] - extent[1]) / 2.],
            extent,
            ratio: [1. / scale; 2],
            count: self.patches.len() as u32,
            _rest: 0,
            places,
        };
        let free = match self.canvases.iter().position(|canvas| !canvas.in_use()) {
            Some(free) => free,
            // As many as there are pictures on their way.
            None => {
                let layout = Layout::Nv12 { luma_scale: 1 };
                self.canvases.push(canvas(&self.device, layout, self.size)?);
                self.canvases.len() - 1
            }
        };
        let canvas = &self.canvases[free];
        // From here on it is in use.
        let picture = canvas.pixel_buffer()?;
        let commands = self.commands.commandBuffer()?;
        let encoder = commands.computeCommandEncoder()?;
        encoder.setComputePipelineState(&self.pipeline);
        // SAFETY: the textures and the parameters the shader declares.
        unsafe {
            // All of the shader's have to be there.
            let patches = (self.patches.iter().map(|(_, texture)| texture))
                .chain(std::iter::repeat(&lumas))
                .take(PATCHES);
            let textures = [&lumas, &chromas].into_iter().chain(canvas.planes());
            for (index, texture) in textures.chain(patches).enumerate() {
                encoder.setTexture_atIndex(Some(texture), index);
            }
            let bytes = NonNull::from(&how).cast();
            encoder.setBytes_length_atIndex(bytes, size_of::<Compose>(), 0);
        }
        let half = |side: u32| side.div_ceil(2) as usize;
        encoder.dispatchThreads_threadsPerThreadgroup(
            threads(half(self.size.0), half(self.size.1)),
            threads(16, 16),
        );
        encoder.endEncoding();
        commands.commit();
        Some(Composing {
            commands,
            picture,
            _film: film.clone(),
        })
    }
}

fn threads(width: usize, height: usize) -> MTLSize {
    MTLSize {
        width,
        height,
        depth: 1,
    }
}
