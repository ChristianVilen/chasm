//! Callbacks from CoreSimulator and SimulatorKit.

use std::ffi::CStr;

use block2::{ManualBlockEncoding, RcBlock};

/// A callback to hand to these frameworks, without arguments: what they pass
/// is read from the objects instead.
///
/// It carries its Objective-C type, which `block2` leaves out by default.
/// The proxies raise an exception for a block without one.
pub fn callback(run: impl Fn() + 'static) -> RcBlock<dyn Fn()> {
    struct Signature;
    // SAFETY: the encoding of `void (^)(void)` where pointers have 8 bytes.
    unsafe impl ManualBlockEncoding for Signature {
        type Arguments = ();
        type Return = ();
        const ENCODING_CSTR: &'static CStr = c"v8@?0";
    }
    RcBlock::with_encoding::<_, _, _, Signature>(run)
}
