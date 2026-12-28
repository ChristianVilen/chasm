//! VideoToolbox's hardware HEVC encoder.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMTimeFlags,
    CMVideoFormatDescriptionGetDimensions,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms, kCMSampleAttachmentKey_NotSync,
    kCMTimeInvalid, kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    CVPixelBuffer, kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunction_sRGB,
    kCVImageBufferYCbCrMatrix_ITU_R_601_4,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionSetProperties,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_ColorPrimaries,
    kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_Quality, kVTCompressionPropertyKey_RealTime,
    kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix,
    kVTProfileLevel_HEVC_Main_AutoLevel,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};

use super::movie::Picture;
use super::mp4::Track;
use crate::simulator::Missing;

/// The longest run of pictures between key frames, which is what a seek may
/// have to decode.
const KEY_FRAME_SECONDS: i32 = 4;

/// An encoded picture, or the status VideoToolbox failed with.
pub type Encoded = Result<(Arc<Track>, Picture), i32>;

/// Whether pictures come as they happen. The encoder leaves some out then if
/// it is too busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    Live,
    Unhurried,
}

/// One compression session, for pictures of one size.
pub struct Encoder {
    session: CFRetained<VTCompressionSession>,
}

// SAFETY: a session may be used from any thread, one at a time.
unsafe impl Send for Encoder {}

impl Encoder {
    /// Fails with VideoToolbox's status, as when there is no hardware encoder
    /// or it takes no picture of this size.
    pub fn new(width: u32, height: u32, quality: f32, pace: Pace) -> Result<Self, i32> {
        let mut session = std::ptr::null_mut();
        let yes = CFBoolean::new(true);
        let no = CFBoolean::new(false);
        let live = CFBoolean::new(pace == Pace::Live);
        // SAFETY: dictionaries of VideoToolbox's keys to the types they take;
        // a valid out pointer that holds a reference after a success.
        unsafe {
            let hardware = CFDictionary::<CFString, CFType>::from_slices(
                &[kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder],
                &[yes.as_ref()],
            );
            let status = VTCompressionSession::create(
                None,
                width as i32,
                height as i32,
                kCMVideoCodecType_HEVC,
                Some(hardware.as_opaque()),
                None,
                None,
                None,
                std::ptr::null_mut(),
                NonNull::from(&mut session),
            );
            let session = NonNull::new(session)
                .filter(|_| status == 0)
                .ok_or(status)?;
            let encoder = Self {
                session: CFRetained::from_raw(session),
            };
            let quality = CFNumber::new_f32(quality);
            let seconds = CFNumber::new_i32(KEY_FRAME_SECONDS);
            let frames = CFNumber::new_i32(KEY_FRAME_SECONDS * 60);
            let properties: [(&CFString, &CFType); 9] = [
                (kVTCompressionPropertyKey_RealTime, live.as_ref()),
                (kVTCompressionPropertyKey_AllowFrameReordering, no.as_ref()),
                (
                    kVTCompressionPropertyKey_ProfileLevel,
                    kVTProfileLevel_HEVC_Main_AutoLevel.as_ref(),
                ),
                (kVTCompressionPropertyKey_Quality, quality.as_ref()),
                (
                    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                    seconds.as_ref(),
                ),
                (
                    kVTCompressionPropertyKey_MaxKeyFrameInterval,
                    frames.as_ref(),
                ),
                (
                    kVTCompressionPropertyKey_ColorPrimaries,
                    kCVImageBufferColorPrimaries_ITU_R_709_2.as_ref(),
                ),
                (
                    kVTCompressionPropertyKey_TransferFunction,
                    kCVImageBufferTransferFunction_sRGB.as_ref(),
                ),
                (
                    kVTCompressionPropertyKey_YCbCrMatrix,
                    kCVImageBufferYCbCrMatrix_ITU_R_601_4.as_ref(),
                ),
            ];
            let (keys, values): (Vec<_>, Vec<_>) = properties.into_iter().unzip();
            let properties = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
            let status = VTSessionSetProperties(encoder.session.as_ref(), properties.as_opaque());
            if status != 0 {
                return Err(status);
            }
            Ok(encoder)
        }
    }

    /// Encodes a picture and gives it to `done`, in order, on a thread of
    /// VideoToolbox's. Pictures must be captured later than the ones before.
    pub fn encode(
        &self,
        picture: &CVPixelBuffer,
        captured_ns: u64,
        done: impl Fn(Encoded) + Send + 'static,
    ) -> Result<(), i32> {
        let time = time(captured_ns);
        let done = Cell::new(Some(done));
        let handler = RcBlock::new(
            move |status: i32, _flags: VTEncodeInfoFlags, sample: *mut CMSampleBuffer| {
                let Some(done) = done.take() else { return };
                if status != 0 {
                    done(Err(status));
                    return;
                }
                // SAFETY: null for a picture the encoder left out, or a
                // sample that lives for the call.
                if let Some(encoded) = unsafe { sample.as_ref() }.and_then(|s| read(s, captured_ns))
                {
                    done(Ok(encoded));
                }
            },
        );
        // SAFETY: valid arguments; VideoToolbox copies the block and keeps
        // the picture for as long as it needs it.
        let status = unsafe {
            self.session.encode_frame_with_output_handler(
                picture,
                time,
                kCMTimeInvalid,
                None,
                std::ptr::null_mut(),
                RcBlock::as_ptr(&handler),
            )
        };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Returns once every picture has been given to its `done`.
    pub fn drain(&self) {
        // SAFETY: an invalid time means all pictures.
        unsafe { self.session.complete_frames(kCMTimeInvalid) };
    }

    /// Returns once the pictures captured by then were given to their `done`,
    /// or left out, which drops it.
    pub fn drain_until(&self, captured_ns: u64) {
        // SAFETY: a valid time.
        unsafe { self.session.complete_frames(time(captured_ns)) };
    }
}

fn time(captured_ns: u64) -> CMTime {
    CMTime {
        value: captured_ns as i64,
        timescale: 1_000_000_000,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: the session is not used again.
        unsafe { self.session.invalidate() };
    }
}

/// Whether this Mac has the encoder that recording needs.
pub fn probe_recording() -> Result<(), Missing> {
    let encoder = Encoder::new(1206, 2622, 0.5, Pace::Live);
    encoder.map(drop).map_err(Missing::HevcEncoder)
}

fn read(sample: &CMSampleBuffer, captured_ns: u64) -> Option<(Arc<Track>, Picture)> {
    // SAFETY: getters of a live sample; the copy goes to a buffer of the
    // length it asks for.
    unsafe {
        let block = sample.data_buffer()?;
        let mut data = vec![0u8; block.data_length()];
        let to = NonNull::new(data.as_mut_ptr().cast::<c_void>())?;
        if block.copy_data_bytes(0, data.len(), to) != 0 {
            return None;
        }
        let format = sample.format_description()?;
        Some((
            Arc::new(track(&format)?),
            Picture {
                captured_ns,
                key: is_key(sample),
                data,
            },
        ))
    }
}

/// A sample is a key frame unless its attachments say otherwise.
fn is_key(sample: &CMSampleBuffer) -> bool {
    // SAFETY: an array with one dictionary of strings to property lists for
    // the sample.
    unsafe {
        let Some(attachments) = sample.sample_attachments_array(false) else {
            return true;
        };
        let attachments = attachments.cast_unchecked::<CFDictionary<CFString, CFType>>();
        attachments
            .get(0)
            .and_then(|first| first.get(kCMSampleAttachmentKey_NotSync))
            .and_then(|value| value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
            != Some(true)
    }
}

fn track(format: &CMFormatDescription) -> Option<Track> {
    // SAFETY: the extension is a dictionary of box names to their contents.
    unsafe {
        let size = CMVideoFormatDescriptionGetDimensions(format);
        let atoms =
            format.extension(kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms)?;
        let atoms = atoms.downcast_ref::<CFDictionary>()?;
        let atoms = atoms.cast_unchecked::<CFString, CFType>();
        let hvcc = atoms.get(&CFString::from_static_str("hvcC"))?;
        Some(Track {
            width: u16::try_from(size.width).ok()?,
            height: u16::try_from(size.height).ok()?,
            hvcc: hvcc.downcast_ref::<CFData>()?.to_vec(),
        })
    }
}
