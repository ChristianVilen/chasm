//! `UNUserNotificationCenter` permission and the `NSDockTile` badge.

use std::ptr::NonNull;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::runtime::Bool;
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNNotificationSetting, UNNotificationSettings,
    UNUserNotificationCenter,
};

use super::{Native, Status};

pub(super) struct System;

impl Native for System {
    fn bundled(&self) -> bool {
        NSBundle::mainBundle().bundleIdentifier().is_some()
    }

    fn request_authorization(&self, done: Box<dyn FnOnce(Result<bool, String>) + Send>) {
        let done = Mutex::new(Some(done));
        let block = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            // SAFETY: when non-null, `error` is a valid `NSError` for the
            // duration of the callback.
            let result = match unsafe { error.as_ref() } {
                Some(error) => Err(error.localizedDescription().to_string()),
                None => Ok(granted.as_bool()),
            };
            if let Some(done) = done.lock().ok().and_then(|mut done| done.take()) {
                done(result);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert
                    | UNAuthorizationOptions::Sound
                    | UNAuthorizationOptions::Badge,
                &block,
            );
    }

    fn status(&self, done: Box<dyn FnOnce(Status) + Send>) {
        let done = Mutex::new(Some(done));
        let block = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: the framework passes a valid settings object for the
            // duration of the callback.
            let settings = unsafe { settings.as_ref() };
            let enabled =
                |setting: UNNotificationSetting| setting == UNNotificationSetting::Enabled;
            let status = match settings.authorizationStatus() {
                UNAuthorizationStatus::NotDetermined => Status::NotDetermined,
                UNAuthorizationStatus::Denied => Status::Denied,
                // Authorized, Provisional and Ephemeral all deliver.
                _ => Status::Authorized {
                    alerts: enabled(settings.alertSetting()),
                    badges: enabled(settings.badgeSetting()),
                },
            };
            if let Some(done) = done.lock().ok().and_then(|mut done| done.take()) {
                done(status);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .getNotificationSettingsWithCompletionHandler(&block);
    }

    fn set_badge_label(&self, label: Option<&str>) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let label = label.map(NSString::from_str);
        NSApplication::sharedApplication(mtm)
            .dockTile()
            .setBadgeLabel(label.as_deref());
    }

    fn badge_label(&self) -> Option<String> {
        let mtm = MainThreadMarker::new()?;
        NSApplication::sharedApplication(mtm)
            .dockTile()
            .badgeLabel()
            .map(|label| label.to_string())
    }
}
