//! VideoToolbox's hardware HEVC decoder.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescriptionCreate,
    kCMBlockBufferAssureMemoryNowFlag, kCMFormatDescriptionExtension_ColorPrimaries,
    kCMFormatDescriptionExtension_FullRangeVideo,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
    kCMFormatDescriptionExtension_TransferFunction, kCMFormatDescriptionExtension_YCbCrMatrix,
    kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    CVImageBuffer, kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunction_sRGB,
    kCVImageBufferYCbCrMatrix_ITU_R_601_4, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionSession,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
};

use crate::picture::Picture;
use crate::record::Track;

/// One decompression session, for the pictures of one file.
pub struct Decoder {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMFormatDescription>,
}

// SAFETY: a session may be used from any thread, one at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    /// Fails with VideoToolbox's status, as without a hardware decoder.
    pub fn new(track: &Track) -> Result<Self, i32> {
        let format = format(track)?;
        let yes = CFBoolean::new(true);
        let kind = CFNumber::new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange as i32);
        let surface = CFDictionary::<CFString, CFType>::empty();
        let mut session = std::ptr::null_mut();
        // SAFETY: dictionaries of VideoToolbox's and CoreVideo's keys to the
        // types they take; a valid out pointer that holds a reference after
        // a success.
        unsafe {
            let hardware = CFDictionary::<CFString, CFType>::from_slices(
                &[kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder],
                &[yes.as_ref()],
            );
            // What GPUI draws.
            let pictures = CFDictionary::<CFString, CFType>::from_slices(
                &[
                    kCVPixelBufferPixelFormatTypeKey,
                    kCVPixelBufferMetalCompatibilityKey,
                    kCVPixelBufferIOSurfacePropertiesKey,
                ],
                &[kind.as_ref(), yes.as_ref(), surface.as_ref()],
            );
            let status = VTDecompressionSession::create(
                None,
                &format,
                Some(hardware.as_opaque()),
                Some(pictures.as_opaque()),
                std::ptr::null(),
                NonNull::from(&mut session),
            );
            let session = NonNull::new(session)
                .filter(|_| status == 0)
                .ok_or(status)?;
            Ok(Self {
                session: CFRetained::from_raw(session),
                format,
            })
        }
    }

    /// Decodes the next picture. With `done` it is given to it on a thread
    /// of VideoToolbox's; without, it is only what later ones build on.
    pub fn decode(
        &self,
        data: &[u8],
        done: Option<impl Fn(Result<Picture, i32>) + Send + 'static>,
    ) -> Result<(), i32> {
        let sample = sample(data, &self.format)?;
        let mut flags = VTDecodeFrameFlags::Frame_EnableAsynchronousDecompression;
        if done.is_none() {
            flags |= VTDecodeFrameFlags::Frame_DoNotOutputFrame;
        }
        let done = Cell::new(done);
        let handler = RcBlock::new(
            move |status: i32,
                  _: VTDecodeInfoFlags,
                  picture: *mut CVImageBuffer,
                  _: CMTime,
                  _: CMTime| {
                let Some(done) = done.take() else { return };
                // SAFETY: null, or a picture that lives for the call and is
                // retained here.
                let picture =
                    NonNull::new(picture).map(|p| Picture::new(unsafe { CFRetained::retain(p) }));
                done(picture.filter(|_| status == 0).ok_or(status));
            },
        );
        // SAFETY: valid arguments; VideoToolbox copies the block.
        let status = unsafe {
            self.session.decode_frame_with_output_handler(
                &sample,
                flags,
                std::ptr::null_mut(),
                RcBlock::as_ptr(&handler),
            )
        };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Returns once every picture asked for was given to its `done`.
    pub fn drain(&self) {
        // SAFETY: a live session.
        unsafe { self.session.wait_for_asynchronous_frames() };
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.drain();
        // SAFETY: the session is not used again.
        unsafe { self.session.invalidate() };
    }
}

fn format(track: &Track) -> Result<CFRetained<CMFormatDescription>, i32> {
    let hvcc = CFData::from_bytes(&track.hvcc);
    let name = CFString::from_static_str("hvcC");
    let atoms = CFDictionary::<CFString, CFType>::from_slices(&[&name], &[hvcc.as_ref()]);
    let full = CFBoolean::new(true);
    let mut format = std::ptr::null();
    // SAFETY: a dictionary of CoreMedia's keys to the types they take; a
    // valid out pointer that holds a reference after a success.
    unsafe {
        let extensions = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
                kCMFormatDescriptionExtension_FullRangeVideo,
                kCMFormatDescriptionExtension_ColorPrimaries,
                kCMFormatDescriptionExtension_TransferFunction,
                kCMFormatDescriptionExtension_YCbCrMatrix,
            ],
            &[
                atoms.as_ref(),
                full.as_ref(),
                kCVImageBufferColorPrimaries_ITU_R_709_2.as_ref(),
                kCVImageBufferTransferFunction_sRGB.as_ref(),
                kCVImageBufferYCbCrMatrix_ITU_R_601_4.as_ref(),
            ],
        );
        let status = CMVideoFormatDescriptionCreate(
            None,
            kCMVideoCodecType_HEVC,
            track.width.into(),
            track.height.into(),
            Some(extensions.as_opaque()),
            NonNull::from(&mut format),
        );
        NonNull::new(format.cast_mut())
            .filter(|_| status == 0)
            .map(|f| CFRetained::from_raw(f))
            .ok_or(status)
    }
}

fn sample(data: &[u8], format: &CMFormatDescription) -> Result<CFRetained<CMSampleBuffer>, i32> {
    let len = data.len();
    let from = NonNull::from(data).cast::<c_void>();
    let (mut block, mut sample) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: the block allocates its own memory of `len`, into which `len`
    // bytes of `data` are copied; valid out pointers that hold a reference
    // after a success.
    unsafe {
        let status = CMBlockBuffer::create_with_memory_block(
            None,
            std::ptr::null_mut(),
            len,
            None,
            std::ptr::null(),
            0,
            len,
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        );
        let block = NonNull::new(block)
            .filter(|_| status == 0)
            .map(|b| CFRetained::from_raw(b))
            .ok_or(status)?;
        let status = CMBlockBuffer::replace_data_bytes(from, &block, 0, len);
        if status != 0 {
            return Err(status);
        }
        let status = CMSampleBuffer::create_ready(
            None,
            Some(&block),
            Some(format),
            1,
            0,
            std::ptr::null(),
            1,
            &len,
            NonNull::from(&mut sample),
        );
        NonNull::new(sample)
            .filter(|_| status == 0)
            .map(|s| CFRetained::from_raw(s))
            .ok_or(status)
    }
}
