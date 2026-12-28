//! The AppKit side of dev control: what orders, floats, places and
//! redraws the window goes through its NSWindow and GPUI's NSView.

use anyhow::{Context, Result, bail};
use gpui::{AnyWindowHandle, App, AsyncApp, Pixels, Size, Window};
use objc2::Message as _;
use objc2::encode::{Encode, Encoding};
use objc2::msg_send;
use objc2::runtime::{AnyObject, Bool};

use super::ScreenFrame;
use crate::macos::ns_view;

/// Whether `window` is ordered in (shown, if perhaps covered), rather
/// than hidden.
pub(super) fn ordered_in(window: &Window) -> Result<bool> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread.
    let shown: Bool = unsafe { msg_send![ns_window, isVisible] };
    Ok(shown.as_bool())
}

/// Asks a hidden window for a frame as AppKit asks a view to redraw:
/// GPUI's view then runs a frame as a display link's tick would, its
/// next-frame callbacks included.
pub(super) fn request_frame(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<()> {
    let view = window.update(cx, |_, window, _| ns_view(window).map(|view| view.retain()))??;
    // SAFETY: on the main thread and outside any update of the window, as
    // AppKit calls it.
    unsafe {
        let layer: *mut AnyObject = msg_send![&*view, layer];
        if layer.is_null() {
            bail!("the window's view has no layer");
        }
        let _: () = msg_send![&*view, displayLayer: layer];
    }
    Ok(())
}

const NS_NORMAL_WINDOW_LEVEL: isize = 0;
const NS_FLOATING_WINDOW_LEVEL: isize = 3;

pub(super) fn resize(window: &mut Window, size: Size<Pixels>, _: &mut App) {
    window.resize(size);
}

/// AppKit has one key window, which stays the user's.
pub(super) async fn set_active(_: AnyWindowHandle, _: bool, _: &mut AsyncApp) -> Result<()> {
    bail!("only the headless Linux demo can change whether its window is active")
}

/// Floats `window` above normal windows and orders it to the front.
pub(super) fn float(window: &Window) -> Result<()> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread.
    unsafe {
        let minimized: Bool = msg_send![ns_window, isMiniaturized];
        if minimized.as_bool() {
            let _: () = msg_send![ns_window, deminiaturize: std::ptr::null::<AnyObject>()];
        }
        let _: () = msg_send![ns_window, setLevel: NS_FLOATING_WINDOW_LEVEL];
        // Unlike orderFront:, this works for an inactive app, and leaves
        // the key window where it is.
        let _: () = msg_send![ns_window, orderFrontRegardless];
    }
    Ok(())
}

/// Takes `window` off the screen, at the normal level, with the real
/// pointer given back.
pub(super) fn hide(window: &Window) -> Result<()> {
    ignore_pointer(window, false)?;
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread.
    unsafe {
        let _: () = msg_send![ns_window, setLevel: NS_NORMAL_WINDOW_LEVEL];
        let _: () = msg_send![ns_window, orderOut: std::ptr::null::<AnyObject>()];
    }
    Ok(())
}

/// Lets the real pointer through `window` to the windows beneath it, or
/// gives it back.
pub(super) fn ignore_pointer(window: &Window, ignore: bool) -> Result<()> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread.
    unsafe {
        let _: () = msg_send![ns_window, setIgnoresMouseEvents: Bool::new(ignore)];
    }
    Ok(())
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

// SAFETY: the layouts and encodings of CoreGraphics' structs.
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}

/// The window's frame, title bar included, from the main screen's top left.
pub(super) fn screen_frame(window: &Window) -> Result<ScreenFrame> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread; NSRect is a CGRect.
    unsafe {
        let number: isize = msg_send![ns_window, windowNumber];
        let frame: CGRect = msg_send![ns_window, frame];
        let screens: *mut AnyObject = msg_send![objc2::class!(NSScreen), screens];
        let screens = screens.as_ref().context("no screens")?;
        let main: *mut AnyObject = msg_send![screens, firstObject];
        let main = main.as_ref().context("no main screen")?;
        let main: CGRect = msg_send![main, frame];
        Ok(ScreenFrame {
            number,
            x: frame.origin.x,
            y: main.size.height - frame.origin.y - frame.size.height,
            width: frame.size.width,
            height: frame.size.height,
            visible: window.is_visible(),
        })
    }
}

/// Moves `window` to the bottom right of its screen's visible frame.
pub(super) fn to_corner(window: &Window) -> Result<()> {
    let ns_window = ns_window(window)?;
    // SAFETY: a live NSWindow, on the main thread; NSRect is a CGRect.
    unsafe {
        let screen: *mut AnyObject = msg_send![ns_window, screen];
        let screen = screen.as_ref().context("the window is on no screen")?;
        let visible: CGRect = msg_send![screen, visibleFrame];
        let frame: CGRect = msg_send![ns_window, frame];
        // Kept on the screen if it is wider than the screen.
        let origin = CGPoint {
            x: (visible.origin.x + visible.size.width - frame.size.width).max(visible.origin.x),
            y: visible.origin.y,
        };
        let _: () = msg_send![ns_window, setFrameOrigin: origin];
    }
    Ok(())
}

/// The NSWindow holding `window`'s view.
fn ns_window(window: &Window) -> Result<&AnyObject> {
    let view = ns_view(window)?;
    // SAFETY: a live view, on the main thread.
    let ns_window: *mut AnyObject = unsafe { msg_send![view, window] };
    // SAFETY: the view's window outlives the view.
    unsafe { ns_window.as_ref() }.context("the view has no window")
}
