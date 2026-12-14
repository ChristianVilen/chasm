//! macOS notifications and the Dock badge. The notification center has
//! one delegate for both foreground presentation and clicks.

use std::cell::OnceCell;
use std::ptr::NonNull;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions as Presentation,
    UNNotificationRequest, UNNotificationResponse, UNNotificationSetting, UNNotificationSettings,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use super::{Content, Native, Status};

#[derive(Default)]
pub(super) struct System {
    // The center only holds a weak reference.
    delegate: OnceCell<Retained<ChasmNotificationDelegate>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The only ivar
    // is a thread-safe sender, as callbacks can arrive on any queue.
    #[unsafe(super(NSObject))]
    #[ivars = super::ClickSender]
    struct ChasmNotificationDelegate;

    unsafe impl NSObjectProtocol for ChasmNotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for ChasmNotificationDelegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn clicked(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &block2::DynBlock<dyn Fn()>,
        ) {
            if is_click(&response.actionIdentifier()) {
                self.ivars()
                    .try_send((
                        response.notification().request().identifier().to_string(),
                        None,
                    ))
                    .ok();
            }
            done.call(());
        }

        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            done: &block2::DynBlock<dyn Fn(Presentation)>,
        ) {
            done.call((Presentation::Banner | Presentation::List,));
        }
    }
);

fn is_click(action: &NSString) -> bool {
    // SAFETY: the framework exports this immutable identifier.
    action == unsafe { UNNotificationDefaultActionIdentifier }
}

fn request(identifier: &str, shown: &Content) -> Retained<UNNotificationRequest> {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&shown.title));
    content.setSubtitle(&NSString::from_str(&shown.subtitle));
    content.setBody(&NSString::from_str(&shown.body));
    content.setThreadIdentifier(&NSString::from_str(&shown.thread));
    UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(identifier),
        &content,
        None,
    )
}

impl Native for System {
    fn listen(&self, clicks: super::ClickSender) {
        let delegate = self.delegate.get_or_init(|| {
            let this = ChasmNotificationDelegate::alloc().set_ivars(clicks);
            // SAFETY: init is NSObject's designated initializer.
            unsafe { msg_send![super(this), init] }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .setDelegate(Some(ProtocolObject::from_ref(&**delegate)));
    }

    fn post(&self, identifier: &str, content: &Content) {
        let request = request(identifier, content);
        let done = RcBlock::new(|error: *mut NSError| {
            // SAFETY: a non-null error lives for the callback.
            if let Some(error) = unsafe { error.as_ref() } {
                eprintln!(
                    "chasm: failed to deliver banner: {}",
                    error.localizedDescription()
                );
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&done));
    }

    fn dismiss(&self, identifier: &str) {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let ids = NSArray::from_retained_slice(&[NSString::from_str(identifier)]);
        center.removePendingNotificationRequestsWithIdentifiers(&ids);
        center.removeDeliveredNotificationsWithIdentifiers(&ids);
    }

    fn supported(&self) -> bool {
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
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Badge,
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

#[test]
fn only_default_actions_route_clicks() {
    // SAFETY: these are immutable framework constants.
    unsafe {
        assert!(is_click(UNNotificationDefaultActionIdentifier));
        assert!(!is_click(
            objc2_user_notifications::UNNotificationDismissActionIdentifier
        ));
    }
    assert!(!is_click(&NSString::from_str("open")));
}

#[test]
fn banners_show_their_content_without_a_sound() {
    let shown = Content {
        title: "Fix the login redirect".into(),
        subtitle: "chasm · fix-login".into(),
        body: "Waiting".into(),
        thread: "project:p1".into(),
    };
    let req = request("chasm:v1:test:s1", &shown);
    assert_eq!(req.identifier().to_string(), "chasm:v1:test:s1");
    assert!(req.trigger().is_none());
    let content = req.content();
    assert_eq!(content.title().to_string(), "Fix the login redirect");
    assert_eq!(content.subtitle().to_string(), "chasm · fix-login");
    assert_eq!(content.body().to_string(), "Waiting");
    assert_eq!(content.threadIdentifier().to_string(), "project:p1");
    assert!(content.sound().is_none());
}
