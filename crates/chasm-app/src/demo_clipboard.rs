//! Gives a demo's app a clipboard of its own, so that copying in it leaves
//! the user's clipboard alone and pasting can't show what is on it.
//!
//! GPUI and the terminal's image paste both ask AppKit for
//! `+[NSPasteboard generalPasteboard]`, which this replaces in the process.
//! WebKit looks the clipboard up by name instead, so a page in the browser
//! pane still uses the user's.
//!
//! Builds without dev control, which is every installed app, leave this
//! module out.

use std::ffi::OsStr;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, Imp, Sel};
use objc2::{ClassType, sel};
use objc2_app_kit::NSPasteboard;

/// The address of the demo's pasteboard, which lives as long as the process.
static OWN: OnceLock<usize> = OnceLock::new();

/// Replaces the clipboard if `scripts/demo-app` started this app, whose
/// `clock` ([`chasm_core::clock::ENV`]) every demo sets. GPUI's platform
/// keeps the clipboard it finds when it is made, so this comes before it.
pub fn init(clock: Option<&OsStr>) {
    if clock.is_none_or(OsStr::is_empty) {
        return;
    }
    OWN.get_or_init(|| {
        let own = Retained::into_raw(NSPasteboard::pasteboardWithUniqueName());
        let method = NSPasteboard::class()
            .metaclass()
            .instance_method(sel!(generalPasteboard))
            .expect("NSPasteboard has a general pasteboard");
        // SAFETY: `general` has the method's signature, and an `Imp` is any
        // such function with its type erased.
        unsafe {
            method.set_implementation(std::mem::transmute::<
                extern "C-unwind" fn(&AnyClass, Sel) -> *mut NSPasteboard,
                Imp,
            >(general));
        }
        own as usize
    });
}

extern "C-unwind" fn general(_: &AnyClass, _: Sel) -> *mut NSPasteboard {
    // Waits for `init` if another thread asks while it runs.
    *OWN.wait() as *mut NSPasteboard
}

#[cfg(test)]
mod tests {
    use objc2_app_kit::NSPasteboardNameGeneral;

    use super::*;

    /// Reads only the pasteboards' names, never their contents.
    #[test]
    fn only_a_demo_gets_its_own_clipboard() {
        // SAFETY: a constant of AppKit's.
        let users = unsafe { NSPasteboardNameGeneral };
        init(None);
        init(Some(OsStr::new("")));
        assert_eq!(&*NSPasteboard::generalPasteboard().name(), users);

        init(Some(OsStr::new("/demo/clock")));
        let own = NSPasteboard::generalPasteboard();
        assert_ne!(&*own.name(), users);
        assert_eq!(NSPasteboard::generalPasteboard().name(), own.name());
    }
}
