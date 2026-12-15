//! The system appearance and accessibility display options the theme
//! follows: light or dark, and Reduce Motion.

use std::ptr::NonNull;

use block2::RcBlock;
use gpui::{App, Task};
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSObjectProtocol, NSOperationQueue, NSString,
    NSUserDefaults, ns_string,
};

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification: &'static NSString;
}

/// Holds OS notification registrations and the task that forwards them to
/// [`crate::theme::sync`], unregistering both observers on drop.
pub struct AppearanceObserver {
    workspace: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    distributed: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    _task: Task<()>,
}

impl Drop for AppearanceObserver {
    fn drop(&mut self) {
        let workspace: &AnyObject = (*self.workspace).as_ref();
        let distributed: &AnyObject = (*self.distributed).as_ref();
        // SAFETY: each token was returned by the matching notification center's
        // `addObserverForName:object:queue:usingBlock:` and remains retained
        // through the removal call.
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .removeObserver(workspace);
            NSDistributedNotificationCenter::defaultCenter().removeObserver(distributed);
        }
    }
}

/// Calls [`crate::theme::sync`] whenever the OS light/dark appearance or
/// accessibility display options change, for as long as the returned observer
/// is kept.
pub fn observe_appearance(cx: &mut App) -> AppearanceObserver {
    let (tx, rx) = async_channel::bounded::<()>(1);
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        tx.try_send(()).ok();
    });
    // SAFETY: notification names are valid AppKit/macOS constants, the main
    // queue runs the block on the UI thread, and the block only sends on a
    // bounded channel.
    let workspace = unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
    };
    let distributed = unsafe {
        NSDistributedNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(ns_string!("AppleInterfaceThemeChangedNotification")),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    let task = cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.update(crate::theme::sync);
        }
    });
    AppearanceObserver {
        workspace,
        distributed,
        _task: task,
    }
}

/// Whether the OS appearance is dark. Reads `AppleInterfaceStyle` from
/// `NSUserDefaults` rather than `NSApplication.effectiveAppearance`, so an
/// application-level appearance override cannot mask OS light/dark changes.
pub fn window_dark(_: &gpui::Window, cx: &App) -> bool {
    system_dark(cx)
}

pub fn system_dark(_cx: &App) -> bool {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(ns_string!("AppleInterfaceStyle"))
        .is_some_and(|style| style.isEqualToString(ns_string!("Dark")))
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
