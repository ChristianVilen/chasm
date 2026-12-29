//! System notifications and the Dock badge, behind an explicit opt-in.
//!
//! Linux uses the desktop notification service while the app runs. There
//! is no permission query or Dock badge; banners are
//! [`Status::Unavailable`] while the session bus has no notification
//! server.
//!
//! On macOS, hosts call [`init`] first thing in their `Application::run` closure, so
//! the notification response handler is registered before the app finishes
//! launching and a click that cold-launches the app reaches it. Clicks that
//! arrive before the host calls [`on_click`] wait in a queue.
//!
//! Nothing prompts the user until [`opt_in`], which asks for alerts and
//! badges together. Once an app is registered with the notification
//! center macOS hides its Dock badge unless badges were authorized.
//!
//! The notification center aborts a process that isn't running from an app
//! bundle, so outside one banners are [`Status::Unavailable`] and only the
//! Dock badge works.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), path = "other.rs")]
mod native;

use std::collections::VecDeque;
use std::rc::Rc;

use gpui::{App, Global, Task};

/// Identifies a notification by channel and session. Posting again with an
/// equal tag replaces the earlier notification, and a click delivers it back.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Tag {
    channel: String,
    session: String,
}

const TAG_PREFIX: &str = "chasm:v1:";

impl Tag {
    /// `None` when either part is empty or the channel contains `:`.
    pub fn new(channel: impl Into<String>, session: impl Into<String>) -> Option<Self> {
        let tag = Self {
            channel: channel.into(),
            session: session.into(),
        };
        (!tag.channel.is_empty() && !tag.channel.contains(':') && !tag.session.is_empty())
            .then_some(tag)
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// The platform identifier, `chasm:v1:<channel>:<session>`.
    pub fn encode(&self) -> String {
        format!("{TAG_PREFIX}{}:{}", self.channel, self.session)
    }

    /// The inverse of [`Tag::encode`]; `None` for identifiers it didn't make.
    pub fn parse(identifier: &str) -> Option<Self> {
        let (channel, session) = identifier.strip_prefix(TAG_PREFIX)?.split_once(':')?;
        Self::new(channel, session)
    }
}

/// What a notification says. Empty fields are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content {
    pub title: String,
    /// A line under the title.
    pub subtitle: String,
    pub body: String,
    /// Notifications with equal threads group together where the system
    /// groups them.
    pub thread: String,
}

/// The operating system's notification permission for this app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No banners: on macOS the app isn't running from a bundle (the Dock
    /// badge still works), on Linux no notification server is there.
    Unavailable,
    /// The user hasn't been asked; [`opt_in`] shows the prompt.
    NotDetermined,
    /// Refused; only System Settings can change it.
    Denied,
    /// Allowed. Alerts and badges can each still be turned off in System
    /// Settings, so the badge may be set but not drawn.
    Authorized { alerts: bool, badges: bool },
}

/// Why [`post`] did or didn't accept a notification for delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostOutcome {
    Posted,
    Unavailable,
    /// Not opted in, or the opt-in request failed.
    NotOptedIn,
    /// The opt-in request is in flight, or permission is refused or unknown.
    NotAuthorized,
}

/// Encoded tag and optional desktop activation token.
type ClickSender = async_channel::Sender<(String, Option<String>)>;
type ClickHandler = Box<dyn FnMut(Tag, Option<String>, &mut App)>;

/// Keeps at most this many clicks for a host that hasn't called [`on_click`].
const PENDING_CLICKS: usize = 32;

/// The calls into the operating system. Completions may run on any thread.
trait Native {
    fn supported(&self) -> bool;
    fn stop(&self) {}
    fn listen(&self, clicks: ClickSender);
    fn post(&self, identifier: &str, content: &Content);
    fn dismiss(&self, identifier: &str);
    /// Requests alert and badge permission; `Ok` holds whether it
    /// was granted.
    fn request_authorization(&self, done: Box<dyn FnOnce(Result<bool, String>) + Send>);
    /// Reads the current permission without prompting. Only called on supported platforms.
    fn status(&self, done: Box<dyn FnOnce(Status) + Send>);
    fn set_badge_label(&self, label: Option<&str>);
    fn badge_label(&self) -> Option<String>;
}

/// Where this process stands on posting. Posting waits for [`OptIn::In`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OptIn {
    Out,
    /// The authorization request with this attempt number is in flight.
    Pending(u64),
    In,
}

struct Notifications {
    native: Rc<dyn Native>,
    opt_in: OptIn,
    attempts: u64,
    status: Option<Status>,
    /// Numbers permission reads, so an older read finishing late can't
    /// overwrite a newer one.
    reads: u64,
    pending_clicks: VecDeque<(Tag, Option<String>)>,
    on_click: Option<ClickHandler>,
}

impl Global for Notifications {}

/// Registers the response handler and reads the current permission. Call
/// once, before anything else in the `Application::run` closure.
pub fn init(cx: &mut App) {
    install(Rc::new(native::System::default()), cx);
}

fn install(native: Rc<dyn Native>, cx: &mut App) {
    let supported = native.supported();
    cx.set_global(Notifications {
        native,
        opt_in: OptIn::Out,
        attempts: 0,
        status: (!supported).then_some(Status::Unavailable),
        reads: 0,
        pending_clicks: VecDeque::new(),
        on_click: None,
    });
    if supported {
        let (tx, rx) = async_channel::unbounded();
        cx.global::<Notifications>().native.listen(tx);
        cx.spawn(async move |cx| {
            while let Ok((identifier, token)) = rx.recv().await {
                if let Some(tag) = Tag::parse(&identifier) {
                    cx.update(|cx| deliver(tag, token, cx));
                }
            }
        })
        .detach();
        refresh(cx).detach();
    }
}

fn deliver(tag: Tag, token: Option<String>, cx: &mut App) {
    let state = cx.global_mut::<Notifications>();
    let Some(mut handler) = state.on_click.take() else {
        if state.pending_clicks.len() == PENDING_CLICKS {
            state.pending_clicks.pop_front();
        }
        state.pending_clicks.push_back((tag, token));
        return;
    };
    handler(tag, token, cx);
    // The handler may have replaced itself.
    cx.global_mut::<Notifications>()
        .on_click
        .get_or_insert(handler);
}

/// Sets the handler for clicked notifications, replacing any earlier one.
/// The second argument is the desktop activation token, when supplied.
/// Clicks that arrived before it follow once the current update finishes,
/// oldest first, so a view can register from its constructor.
pub fn on_click(cx: &mut App, handler: impl FnMut(Tag, Option<String>, &mut App) + 'static) {
    cx.global_mut::<Notifications>().on_click = Some(Box::new(handler));
    cx.defer(|cx| {
        let pending = std::mem::take(&mut cx.global_mut::<Notifications>().pending_clicks);
        for (tag, token) in pending {
            deliver(tag, token, cx);
        }
    });
}

/// The last permission read, or `None` before the first read completes.
pub fn status(cx: &App) -> Option<Status> {
    cx.global::<Notifications>().status
}

/// Whether [`opt_in`] has completed and [`opt_out`] hasn't followed.
pub fn opted_in(cx: &App) -> bool {
    cx.global::<Notifications>().opt_in == OptIn::In
}

/// Resolves to what `rx` receives, or `fallback` if its sender is dropped.
/// The work feeding `rx` runs detached, so dropping the returned task
/// doesn't cancel the state updates.
fn forward<R: 'static>(cx: &App, rx: async_channel::Receiver<R>, fallback: R) -> Task<R> {
    cx.foreground_executor()
        .spawn(async move { rx.recv().await.unwrap_or(fallback) })
}

/// Rereads the permission, e.g. when the app becomes active again after the
/// user may have changed it in System Settings.
pub fn refresh(cx: &mut App) -> Task<Status> {
    let state = cx.global_mut::<Notifications>();
    let native = state.native.clone();
    if !native.supported() {
        return Task::ready(Status::Unavailable);
    }
    state.reads += 1;
    let read = state.reads;
    let (native_tx, native_rx) = async_channel::bounded(1);
    native.status(Box::new(move |status| {
        native_tx.try_send(status).ok();
    }));
    let (tx, rx) = async_channel::bounded(1);
    cx.spawn(async move |cx| {
        // A dropped completion leaves the permission unknown.
        let status = native_rx.recv().await.unwrap_or(Status::NotDetermined);
        cx.update(|cx| {
            let state = cx.global_mut::<Notifications>();
            if state.reads == read {
                state.status = Some(status);
            }
        });
        tx.try_send(status).ok();
    })
    .detach();
    forward(cx, rx, Status::NotDetermined)
}

/// Asks for alert and badge permission, prompting the first time,
/// and enables posting for this process once the request completes.
/// Resolves to the permission after the request, or the request's error,
/// which leaves posting disabled.
pub fn opt_in(cx: &mut App) -> Task<Result<Status, String>> {
    let state = cx.global_mut::<Notifications>();
    let native = state.native.clone();
    if !native.supported() {
        state.opt_in = OptIn::In;
        return Task::ready(Ok(Status::Unavailable));
    }
    state.attempts += 1;
    let attempt = state.attempts;
    state.opt_in = OptIn::Pending(attempt);
    let (native_tx, native_rx) = async_channel::bounded(1);
    native.request_authorization(Box::new(move |result| {
        native_tx.try_send(result).ok();
    }));
    let (tx, rx) = async_channel::bounded(1);
    cx.spawn(async move |cx| {
        let result = match native_rx.recv().await {
            Ok(Ok(_granted)) => Ok(cx.update(refresh).await),
            Ok(Err(error)) => Err(error),
            Err(_) => Err("authorization request dropped".to_owned()),
        };
        cx.update(|cx| {
            let state = cx.global_mut::<Notifications>();
            // A later opt_in or opt_out supersedes this attempt.
            if state.opt_in == OptIn::Pending(attempt) {
                state.opt_in = if result.is_ok() {
                    OptIn::In
                } else {
                    OptIn::Out
                };
            }
        });
        tx.try_send(result).ok();
    })
    .detach();
    forward(cx, rx, Err("opt-in dropped".to_owned()))
}

/// Stops posting for this process, including an opt-in still in flight.
/// The OS permission is unchanged.
pub fn opt_out(cx: &mut App) {
    let state = cx.global_mut::<Notifications>();
    state.opt_in = OptIn::Out;
    state.native.stop();
}

/// Posts a silent notification replacing any earlier one with an equal
/// tag, if opted in and authorized. Sounds play through
/// [`crate::sound`], whether or not a banner is shown.
pub fn post(cx: &mut App, tag: &Tag, content: &Content) -> PostOutcome {
    let state = cx.global_mut::<Notifications>();
    match (state.status, state.opt_in) {
        (Some(Status::Unavailable), _) => PostOutcome::Unavailable,
        (_, OptIn::Out) => PostOutcome::NotOptedIn,
        (Some(Status::Authorized { .. }), OptIn::In) => {
            state.native.post(&tag.encode(), content);
            PostOutcome::Posted
        }
        _ => PostOutcome::NotAuthorized,
    }
}

/// Removes the notification with this tag, if one is shown or pending.
pub fn dismiss(cx: &mut App, tag: &Tag) {
    let state = cx.global_mut::<Notifications>();
    if state.native.supported() {
        state.native.dismiss(&tag.encode());
    }
}

/// Shows `count` on the Dock icon, or no badge for zero. Works without
/// notification permission or a bundle.
pub fn set_badge(cx: &App, count: usize) {
    let label = (count > 0).then(|| count.to_string());
    cx.global::<Notifications>()
        .native
        .set_badge_label(label.as_deref());
}

/// The Dock badge's current label.
pub fn badge_label(cx: &App) -> Option<String> {
    cx.global::<Notifications>().native.badge_label()
}

type AuthDone = Box<dyn FnOnce(Result<bool, String>) + Send>;

/// A stand-in notification backend for dev-controlled demos and tests, so
/// the real macOS permission dialog or desktop notification service is
/// never touched.
struct StandIn {
    status: std::sync::Mutex<Status>,
    badge: std::sync::Mutex<Option<String>>,
    hold_auth: std::sync::Mutex<bool>,
    pending_auth: std::sync::Mutex<Option<AuthDone>>,
}

struct GlobalStandIn(Rc<StandIn>);

impl Global for GlobalStandIn {}

impl Native for StandIn {
    fn supported(&self) -> bool {
        *self.status.lock().unwrap() != Status::Unavailable
    }

    fn listen(&self, _: ClickSender) {}
    fn post(&self, _: &str, _: &Content) {}
    fn dismiss(&self, _: &str) {}

    fn request_authorization(&self, done: Box<dyn FnOnce(Result<bool, String>) + Send>) {
        if *self.hold_auth.lock().unwrap() {
            *self.pending_auth.lock().unwrap() = Some(done);
            return;
        }
        let mut status = self.status.lock().unwrap();
        let granted = match *status {
            Status::NotDetermined => {
                *status = Status::Authorized {
                    alerts: true,
                    badges: true,
                };
                true
            }
            Status::Authorized { alerts, .. } => alerts,
            Status::Denied | Status::Unavailable => false,
        };
        drop(status);
        done(Ok(granted));
    }

    fn status(&self, done: Box<dyn FnOnce(Status) + Send>) {
        let status = *self.status.lock().unwrap();
        done(status);
    }

    fn set_badge_label(&self, label: Option<&str>) {
        *self.badge.lock().unwrap() = label.map(str::to_owned);
    }

    fn badge_label(&self) -> Option<String> {
        self.badge.lock().unwrap().clone()
    }
}

/// Like [`init`], with an in-memory stand-in starting at `status` that
/// never prompts the operating system.
pub fn init_stand_in(cx: &mut App, status: Status) {
    let stand_in = Rc::new(StandIn {
        status: std::sync::Mutex::new(status),
        badge: std::sync::Mutex::new(None),
        hold_auth: std::sync::Mutex::new(false),
        pending_auth: std::sync::Mutex::new(None),
    });
    cx.set_global(GlobalStandIn(stand_in.clone()));
    install(stand_in, cx);
    let state = cx.global_mut::<Notifications>();
    state.reads += 1;
    state.status = Some(status);
}

/// Updates the stand-in's permission status, if [`init_stand_in`] was used.
pub fn set_stand_in_status(cx: &mut App, status: Status) -> bool {
    let Some(stand_in) = cx.try_global::<GlobalStandIn>().map(|g| g.0.clone()) else {
        return false;
    };
    *stand_in.status.lock().unwrap() = status;
    let state = cx.global_mut::<Notifications>();
    state.reads += 1;
    state.status = Some(status);
    true
}

/// Makes the stand-in hold authorization requests open until
/// [`answer_stand_in_auth`] resolves them (or resolve them immediately when
/// `hold` is false).
pub fn set_stand_in_hold_auth(cx: &App, hold: bool) -> bool {
    let Some(stand_in) = cx.try_global::<GlobalStandIn>().map(|g| g.0.clone()) else {
        return false;
    };
    *stand_in.hold_auth.lock().unwrap() = hold;
    true
}

/// Resolves a held authorization request on the stand-in with `status`.
pub fn answer_stand_in_auth(cx: &mut App, status: Status) -> bool {
    let Some(stand_in) = cx.try_global::<GlobalStandIn>().map(|g| g.0.clone()) else {
        return false;
    };
    *stand_in.status.lock().unwrap() = status;
    let done = stand_in.pending_auth.lock().unwrap().take();
    if let Some(done) = done {
        let granted = matches!(status, Status::Authorized { alerts: true, .. });
        done(Ok(granted));
        true
    } else {
        false
    }
}

/// Whether the stand-in currently holds an open authorization request.
pub fn stand_in_asking(cx: &App) -> bool {
    cx.try_global::<GlobalStandIn>()
        .is_some_and(|g| g.0.pending_auth.lock().unwrap().is_some())
}

/// What a system made by [`init_for_tests`] was given.
#[cfg(feature = "test-support")]
#[derive(Default)]
pub struct Given {
    pub posted: std::cell::RefCell<Vec<(Tag, Content)>>,
    pub dismissed: std::cell::RefCell<Vec<Tag>>,
}

/// Like [`init`], with a system that grants every request at once and
/// reads `status` as the permission, for hosts' tests.
#[cfg(feature = "test-support")]
pub fn init_for_tests(cx: &mut App, status: Status) -> Rc<Given> {
    struct Granting(Status, Rc<Given>);
    impl Native for Granting {
        fn supported(&self) -> bool {
            self.0 != Status::Unavailable
        }
        fn listen(&self, _: ClickSender) {}
        fn post(&self, identifier: &str, content: &Content) {
            let tag = Tag::parse(identifier).expect("a tag");
            self.1.posted.borrow_mut().push((tag, content.clone()));
        }
        fn dismiss(&self, identifier: &str) {
            let tag = Tag::parse(identifier).expect("a tag");
            self.1.dismissed.borrow_mut().push(tag);
        }
        fn request_authorization(&self, done: Box<dyn FnOnce(Result<bool, String>) + Send>) {
            done(Ok(self.0 != Status::Denied));
        }
        fn status(&self, done: Box<dyn FnOnce(Status) + Send>) {
            done(self.0);
        }
        fn set_badge_label(&self, _: Option<&str>) {}
        fn badge_label(&self) -> Option<String> {
            None
        }
    }
    let given = Rc::new(Given::default());
    install(Rc::new(Granting(status, given.clone())), cx);
    given
}

#[cfg(test)]
mod tests;
