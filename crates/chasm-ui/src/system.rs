//! The system appearance and accessibility display options the theme
//! follows: light or dark, Reduce Transparency and Reduce Motion.

use std::ptr::NonNull;

use block2::RcBlock;
use gpui::App;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSWorkspace};
use objc2_foundation::{NSArray, NSNotification, NSObjectProtocol, NSOperationQueue, NSString};

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification: &'static NSString;
}

pub type AppearanceObserver = Retained<ProtocolObject<dyn NSObjectProtocol>>;

/// Calls [`crate::theme::sync`] whenever the accessibility display options
/// change, for as long as the returned observer is kept.
pub fn observe_appearance(cx: &mut App) -> AppearanceObserver {
    let (tx, rx) = async_channel::bounded::<()>(1);
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        tx.try_send(()).ok();
    });
    // SAFETY: the notification name is an AppKit constant, the main queue
    // runs the block on the thread that registered it, and the block only
    // sends on a channel.
    let observer = unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
    };
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.update(crate::theme::sync);
        }
    })
    .detach();
    observer
}

/// Whether the app's effective appearance is dark. Matches against Aqua and
/// Dark Aqua so the Increase Contrast variants count too; gpui's
/// `WindowAppearance` reports those as light.
pub fn window_dark(_: &gpui::Window, cx: &App) -> bool {
    system_dark(cx)
}

pub fn system_dark(_cx: &App) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    // SAFETY: the names are AppKit constants.
    let (aqua, dark_aqua) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let best = NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[aqua, dark_aqua]));
    best.is_some_and(|name| &*name == dark_aqua)
}

pub fn reduce_transparency() -> bool {
    // objc2-app-kit declares this under its NSAccessibility feature, which
    // gpui's dependency graph doesn't enable.
    // SAFETY: an NSWorkspace property returning BOOL, available since 10.10.
    unsafe {
        msg_send![
            &*NSWorkspace::sharedWorkspace(),
            accessibilityDisplayShouldReduceTransparency
        ]
    }
}

pub fn reduce_motion() -> bool {
    // SAFETY: an NSWorkspace property returning BOOL, available since 10.12.
    unsafe {
        msg_send![
            &*NSWorkspace::sharedWorkspace(),
            accessibilityDisplayShouldReduceMotion
        ]
    }
}

/// Drops whatever an input method is composing in `window`, so that it
/// isn't committed to the input focused next. The whole window is one
/// text input to the system, which keeps a composition across focus
/// moving between inputs inside it.
pub fn discard_composition(window: &gpui::Window) {
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: GPUI's view, alive as long as `window`, on the main thread;
    // a view with no input context answers nil, which takes messages.
    unsafe {
        let view = handle.ns_view.cast::<AnyObject>().as_ref();
        let context: *mut AnyObject = msg_send![view, inputContext];
        if let Some(context) = context.as_ref() {
            let _: () = msg_send![context, discardMarkedText];
        }
    }
}
