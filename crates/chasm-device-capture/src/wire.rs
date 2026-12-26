//! What a capture and its viewers say to each other.
//!
//! Each message is one Mach message: an ID, a payload of little-endian
//! integers, and possibly port rights. [`crate::mach`] moves them; this module
//! only says what the bytes mean.
//!
//! A viewer looks the service up by name and sends [`Hello`] with a port of
//! its own. The capture answers there with [`Refused`], or with [`Welcome`]
//! and a second port, which stands for this connection: the viewer sends
//! everything else to it, and it dies with the connection. The capture then
//! says how its device is ([`Status`]) and, once there are pictures, sends a
//! [`Pool`] with a right to each surface of it, and a [`Frame`] for each
//! picture drawn into one. It draws the next only after the viewer's [`Ack`],
//! so a viewer that stops taking pictures stops the work, and gets the newest
//! one when it resumes. Each viewer has surfaces of its own, so one that
//! keeps its pictures holds up no other.
//!
//! # Surfaces
//!
//! The capture never writes a surface that is unacknowledged or in use
//! (`IOSurfaceIsInUse`). A viewer wraps the surface in a `CVPixelBuffer`
//! before it acknowledges. That wrapper, and any Metal texture made from it,
//! count as uses in every process until released, and the kernel drops the
//! uses of a viewer that dies.
//!
//! # Versioning
//!
//! A capture lives in a device shim, which outlives the app and routinely
//! meets a newer one, so messages only ever grow:
//!
//! - Fields are added at the end of a payload. A reader takes the fields it
//!   knows, ignores what follows them, and refuses a payload shorter than the
//!   first version's. A field added later reads as `None` from an older peer.
//! - An unknown message ID is ignored, but a new message is sent only on a
//!   connection whose [`Hello`] and [`Welcome`] both carry its feature bit.
//! - [`Hello`], [`Welcome`] and [`Refused`] never change meaning, so any two
//!   builds can at least tell each other that they don't match.
//! - The number of surfaces, their pixel format and their scale come with each
//!   [`Pool`]; neither side assumes its own build's.

/// Raised only for a change that growing a message can't express.
pub const PROTOCOL: u32 = 1;
/// The feature bits this build knows.
pub const FEATURES: u64 = 0;
/// More surfaces than any pool has, which bounds a message's size.
pub const MAX_SLOTS: usize = 16;

/// Full-range bi-planar 4:2:0, as CoreVideo names it (`420f`).
pub const NV12: u32 = u32::from_be_bytes(*b"420f");

macro_rules! messages {
    ($($(#[$doc:meta])* $name:ident = $id:literal {
        $($(#[$field_doc:meta])* $field:ident: $ty:ty),* $(,)?
    })*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name { $($(#[$field_doc])* pub $field: $ty),* }

        impl Message for $name {
            const ID: i32 = $id;
            fn encode(&self) -> Vec<u8> {
                let mut out = Vec::new();
                $(out.extend_from_slice(&self.$field.to_le_bytes());)*
                out
            }
            fn decode(payload: &[u8]) -> Option<Self> {
                let mut rest = payload;
                $(let $field = {
                    let (bytes, tail) = rest.split_first_chunk()?;
                    rest = tail;
                    <$ty>::from_le_bytes(*bytes)
                };)*
                let _ = rest;
                Some(Self { $($field),* })
            }
        }
    )*};
}

pub trait Message: Sized {
    const ID: i32;
    fn encode(&self) -> Vec<u8>;
    /// `None` if the payload is shorter than the message.
    fn decode(payload: &[u8]) -> Option<Self>;
}

messages! {
    /// Viewer to capture, with a send right to the viewer's port.
    Hello = 0x6366_0001 {
        protocol: u32,
        /// 0 or 1, as in [`Visible`].
        visible: u32,
        features: u64,
    }
    /// The viewer holds the picture and is ready for another.
    Ack = 0x6366_0002 {
        generation: u32,
        reserved: u32,
        seq: u64,
    }
    /// Whether the viewer's picture can be seen. A hidden one costs nothing.
    Visible = 0x6366_0003 {
        visible: u32,
    }
    /// Capture to viewer: the connection stands, with a send right to the
    /// port for the viewer's other messages.
    Welcome = 0x6366_0101 {
        protocol: u32,
        reserved: u32,
        /// Those of the viewer's features the capture knows too.
        features: u64,
    }
    /// The capture won't serve this viewer. It says nothing more.
    Refused = 0x6366_0102 {
        /// The capture's own protocol.
        protocol: u32,
        /// A `REFUSED_` value.
        reason: u32,
    }
    /// How the device is, as a [`ScreenState`] code.
    Status = 0x6366_0103 {
        state: u32,
    }
    /// The surfaces that following frames are drawn into, with a send right
    /// to each. It replaces the previous pool.
    Pool = 0x6366_0104 {
        generation: u32,
        slots: u32,
        /// A CoreVideo pixel format; [`NV12`] so far.
        format: u32,
        /// Luma samples to a screen pixel, each way. At 2 the chroma, which
        /// has half the luma's resolution, matches the screen's.
        luma_scale: u32,
        /// The upright picture in screen pixels.
        width: u32,
        height: u32,
    }
    /// A picture is ready in a slot of the pool.
    Frame = 0x6366_0105 {
        generation: u32,
        slot: u32,
        seq: u64,
        /// When the screen changed and when this was sent, on the capture
        /// clock.
        captured_ns: u64,
        sent_ns: u64,
        /// How the interface was turned; the picture is upright already.
        orientation: u32,
        /// The screen it shows, as in [`crate::Geometry`].
        screen: u32,
    }
}

pub const REFUSED_PROTOCOL: u32 = 1;
pub const REFUSED_PEER: u32 = 2;
pub const REFUSED_FULL: u32 = 3;

/// Whether there are pictures to be had from the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenState {
    /// The device is running and its screen is readable.
    Live,
    /// The device isn't booted.
    Off,
    /// The device is booted and hasn't shown a screen yet.
    Starting,
    /// This macOS or Xcode doesn't offer what capture needs.
    Unsupported,
    /// A state only a newer build knows.
    Unknown(u32),
}

impl ScreenState {
    pub fn code(self) -> u32 {
        match self {
            Self::Live => 0,
            Self::Off => 1,
            Self::Starting => 2,
            Self::Unsupported => 3,
            Self::Unknown(code) => code,
        }
    }

    pub fn from_code(code: u32) -> Self {
        match code {
            0 => Self::Live,
            1 => Self::Off,
            2 => Self::Starting,
            3 => Self::Unsupported,
            other => Self::Unknown(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The bytes that shims already running send and expect. A change here
    /// breaks them: add fields at the end and extend the readers instead.
    #[test]
    fn the_first_version_keeps_its_bytes() {
        let hello = Hello {
            protocol: 1,
            visible: 1,
            features: 2,
        };
        assert_eq!(hex(&hello.encode()), "01000000010000000200000000000000");
        let ack = Ack {
            generation: 3,
            reserved: 0,
            seq: 4,
        };
        assert_eq!(hex(&ack.encode()), "03000000000000000400000000000000");
        assert_eq!(hex(&Visible { visible: 1 }.encode()), "01000000");
        let welcome = Welcome {
            protocol: 1,
            reserved: 0,
            features: 0,
        };
        assert_eq!(hex(&welcome.encode()), "01000000000000000000000000000000");
        let refused = Refused {
            protocol: 1,
            reason: REFUSED_PEER,
        };
        assert_eq!(hex(&refused.encode()), "0100000002000000");
        assert_eq!(hex(&Status { state: 2 }.encode()), "02000000");
        let pool = Pool {
            generation: 5,
            slots: 4,
            format: NV12,
            luma_scale: 2,
            width: 1206,
            height: 2622,
        };
        assert_eq!(
            hex(&pool.encode()),
            "0500000004000000663032340200\
             0000b60400003e0a0000"
        );
        let frame = Frame {
            generation: 5,
            slot: 1,
            seq: 6,
            captured_ns: 7,
            sent_ns: 8,
            orientation: 3,
            screen: 1,
        };
        assert_eq!(
            hex(&frame.encode()),
            "0500000001000000060000000000000007000000000000000800000000000000\
             0300000001000000"
        );
        assert_eq!(
            [
                Hello::ID,
                Ack::ID,
                Visible::ID,
                Welcome::ID,
                Refused::ID,
                Status::ID,
                Pool::ID,
                Frame::ID
            ],
            [
                0x6366_0001,
                0x6366_0002,
                0x6366_0003,
                0x6366_0101,
                0x6366_0102,
                0x6366_0103,
                0x6366_0104,
                0x6366_0105
            ]
        );
    }

    #[test]
    fn a_longer_message_reads_as_this_version_and_a_shorter_one_does_not() {
        let hello = Hello {
            protocol: 9,
            visible: 0,
            features: u64::MAX,
        };
        let mut newer = hello.encode();
        newer.extend_from_slice(&[0xff; 12]);
        assert_eq!(Hello::decode(&newer), Some(hello));
        assert_eq!(Hello::decode(&newer[..15]), None);
        assert_eq!(Visible::decode(&[]), None);
    }

    #[test]
    fn states_of_a_newer_build_survive() {
        for code in 0..8 {
            assert_eq!(ScreenState::from_code(code).code(), code);
        }
        assert_eq!(ScreenState::from_code(7), ScreenState::Unknown(7));
    }
}
