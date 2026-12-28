//! A picture in CoreVideo's memory.

use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};

use crate::nv12::{self, Plane};

/// An upright picture in full-range NV12 of BT.601, which is what GPUI's
/// `surface()` draws.
#[derive(Clone, Debug)]
pub struct Picture(CFRetained<CVPixelBuffer>);

// SAFETY: a pixel buffer may be used and released on any thread, and nobody
// writes to one that is kept as a picture: neither the decoder that made it,
// nor a capture, which leaves a surface alone while a reference to it lives.
unsafe impl Send for Picture {}
// SAFETY: as above.
unsafe impl Sync for Picture {}

impl Picture {
    pub(crate) fn new(buffer: CFRetained<CVPixelBuffer>) -> Self {
        Self(buffer)
    }

    pub fn buffer(&self) -> &CFRetained<CVPixelBuffer> {
        &self.0
    }

    /// The pixels of the area `width` by `height` from `left`, `top` as sRGB,
    /// three bytes each, row by row. The luma has `luma_scale` samples to a
    /// pixel each way. `None` if the area isn't all in the picture, or it
    /// can't be read.
    pub fn rgb(&self, area: [u32; 4], luma_scale: u32) -> Option<Vec<u8>> {
        self.read(area, luma_scale, |planes| {
            nv12::rgb(planes, area, luma_scale)
        })
    }

    /// The `width` by `height` pixels from its top left, made `to` pixels
    /// wide and high, as [`Self::rgb`] gives them. It has a luma sample to a
    /// pixel.
    pub fn rgb_scaled(&self, [width, height]: [u32; 2], to: [u32; 2]) -> Option<Vec<u8>> {
        self.read([0, 0, width, height], 1, |planes| {
            nv12::rgb_scaled(planes, [width, height], to)
        })
    }

    /// Has `with` read its planes, if `area` is all in it.
    fn read<T>(
        &self,
        area: [u32; 4],
        luma_scale: u32,
        with: impl FnOnce([Plane<'_>; 2]) -> Option<T>,
    ) -> Option<T> {
        let picture = &*self.0;
        let [left, top, width, height] = area.map(|v| v as usize);
        let scale = luma_scale as usize;
        if CVPixelBufferGetPlaneCount(picture) != 2
            || (left + width) * scale > CVPixelBufferGetWidthOfPlane(picture, 0)
            || (top + height) * scale > CVPixelBufferGetHeightOfPlane(picture, 0)
        {
            return None;
        }
        let plane = |number| {
            let base = CVPixelBufferGetBaseAddressOfPlane(picture, number).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRowOfPlane(picture, number);
            let length = stride * CVPixelBufferGetHeightOfPlane(picture, number);
            // SAFETY: a locked buffer's plane is this many readable bytes,
            // which nothing writes to while a reference to the buffer lives.
            let bytes =
                (!base.is_null()).then(|| unsafe { std::slice::from_raw_parts(base, length) });
            bytes.map(|bytes| Plane { bytes, stride })
        };
        let flags = CVPixelBufferLockFlags::ReadOnly;
        // SAFETY: the buffer outlives the call, and is unlocked below.
        if unsafe { CVPixelBufferLockBaseAddress(picture, flags) } != 0 {
            return None;
        }
        let planes = plane(0).zip(plane(1));
        let read = planes.and_then(|(luma, chroma)| with([luma, chroma]));
        // SAFETY: it was locked above with the same flags, and its planes are
        // read no more.
        unsafe { CVPixelBufferUnlockBaseAddress(picture, flags) };
        read
    }
}
