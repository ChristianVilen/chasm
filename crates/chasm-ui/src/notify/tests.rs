use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, SystemNotificationResponse, TestAppContext};

use super::*;

type Pending<T> = Arc<Mutex<Vec<Box<dyn FnOnce(T) + Send>>>>;

/// Holds completions until the test runs them, like the asynchronous
/// notification center.
#[derive(Default)]
struct Fake {
    bundled: bool,
    requests: Pending<Result<bool, String>>,
    reads: Pending<Status>,
    badge: RefCell<Option<String>>,
}

impl Native for Fake {
    fn bundled(&self) -> bool {
        self.bundled
    }

    fn request_authorization(&self, done: Box<dyn FnOnce(Result<bool, String>) + Send>) {
        self.requests.lock().unwrap().push(done);
    }

    fn status(&self, done: Box<dyn FnOnce(Status) + Send>) {
        self.reads.lock().unwrap().push(done);
    }

    fn set_badge_label(&self, label: Option<&str>) {
        *self.badge.borrow_mut() = label.map(str::to_owned);
    }

    fn badge_label(&self) -> Option<String> {
        self.badge.borrow().clone()
    }
}

fn complete<T: Clone>(pending: &Pending<T>, value: T) -> usize {
    let done: Vec<_> = pending.lock().unwrap().drain(..).collect();
    let count = done.len();
    for done in done {
        done(value.clone());
    }
    count
}

const GRANTED: Status = Status::Authorized {
    alerts: true,
    badges: true,
};

fn setup(cx: &mut TestAppContext, bundled: bool) -> Rc<Fake> {
    let fake = Rc::new(Fake {
        bundled,
        ..Fake::default()
    });
    cx.update(|cx| {
        // The test platform records posts only for an identified app.
        cx.set_app_identity("fi.zendit.chasm.test", "chasm test");
        install(fake.clone(), cx);
    });
    fake
}

fn tag(session: &str) -> Tag {
    Tag::new("dev-test", session).unwrap()
}

fn click(cx: &mut TestAppContext, identifier: &str) {
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: identifier.to_owned().into(),
        action_id: None,
    });
    cx.run_until_parked();
}

#[test]
fn tags_round_trip_and_reject_foreign_identifiers() {
    let tag = Tag::new("dev-a_b", "s:1/é").unwrap();
    assert_eq!(tag.encode(), "chasm:v1:dev-a_b:s:1/é");
    assert_eq!(Tag::parse(&tag.encode()), Some(tag));
    for bad in [
        "",
        "chasm:v1:",
        "chasm:v1:chan",
        "chasm:v1::s",
        "chasm:v1:chan:",
        "chasm:v2:chan:s",
        "other:chan:s",
    ] {
        assert_eq!(Tag::parse(bad), None, "{bad:?}");
    }
    assert_eq!(Tag::new("a:b", "s"), None);
    assert_eq!(Tag::new("", "s"), None);
    assert_eq!(Tag::new("c", ""), None);
}

#[gpui::test]
async fn posts_only_after_opt_in_completes_with_authorization(cx: &mut TestAppContext) {
    let fake = setup(cx, true);
    // The startup read finds an earlier grant; still not opted in.
    assert_eq!(complete(&fake.reads, GRANTED), 1);
    cx.run_until_parked();
    let post = |cx: &mut TestAppContext| cx.update(|cx| post(cx, &tag("s1"), "chasm", "Waiting"));
    assert_eq!(post(cx), PostOutcome::NotOptedIn);

    // Even with the earlier grant cached, a pending request never posts,
    // so GPUI's narrower request can't run first.
    let opted = cx.update(opt_in);
    assert_eq!(post(cx), PostOutcome::NotAuthorized);
    assert_eq!(complete(&fake.requests, Ok(true)), 1);
    cx.run_until_parked();
    assert_eq!(complete(&fake.reads, GRANTED), 1);
    cx.run_until_parked();
    assert_eq!(opted.await, Ok(GRANTED));

    assert_eq!(post(cx), PostOutcome::Posted);
    assert_eq!(post(cx), PostOutcome::Posted);
    let delivered = cx.delivered_system_notifications();
    assert_eq!(delivered.len(), 1, "an equal tag replaces");
    assert_eq!(delivered[0].tag, "chasm:v1:dev-test:s1");
    assert!(delivered[0].actions.is_empty());

    cx.update(|cx| dismiss(cx, &tag("s1")));
    assert!(cx.delivered_system_notifications().is_empty());

    cx.update(opt_out);
    assert_eq!(post(cx), PostOutcome::NotOptedIn);
}

#[gpui::test]
async fn denial_and_request_errors_do_not_post(cx: &mut TestAppContext) {
    let fake = setup(cx, true);
    complete(&fake.reads, Status::NotDetermined);
    let opted = cx.update(opt_in);
    complete(&fake.requests, Ok(false));
    cx.run_until_parked();
    complete(&fake.reads, Status::Denied);
    cx.run_until_parked();
    assert_eq!(opted.await, Ok(Status::Denied));
    let outcome = cx.update(|cx| post(cx, &tag("s1"), "chasm", "Waiting"));
    assert_eq!(outcome, PostOutcome::NotAuthorized);

    assert!(cx.shown_system_notifications().is_empty());
}

#[gpui::test]
async fn a_failed_request_leaves_posting_off_despite_a_grant(cx: &mut TestAppContext) {
    let fake = setup(cx, true);
    complete(&fake.reads, GRANTED);
    let opted = cx.update(opt_in);
    complete(&fake.requests, Err("boom".into()));
    cx.run_until_parked();
    assert_eq!(opted.await, Err("boom".into()));
    let outcome = cx.update(|cx| post(cx, &tag("s1"), "chasm", "Waiting"));
    assert_eq!(outcome, PostOutcome::NotOptedIn);
    assert!(cx.shown_system_notifications().is_empty());
}

#[gpui::test]
async fn opt_out_cancels_a_pending_opt_in(cx: &mut TestAppContext) {
    let fake = setup(cx, true);
    complete(&fake.reads, GRANTED);
    // Dropping the task doesn't stop the request's bookkeeping.
    drop(cx.update(opt_in));
    cx.update(opt_out);
    complete(&fake.requests, Ok(true));
    cx.run_until_parked();
    complete(&fake.reads, GRANTED);
    cx.run_until_parked();
    assert!(!cx.update(|cx| opted_in(cx)));

    drop(cx.update(opt_in));
    complete(&fake.requests, Ok(true));
    cx.run_until_parked();
    complete(&fake.reads, GRANTED);
    cx.run_until_parked();
    assert!(cx.update(|cx| opted_in(cx)));
}

#[gpui::test]
async fn a_late_older_read_does_not_overwrite_a_newer_one(cx: &mut TestAppContext) {
    let fake = setup(cx, true);
    // The startup read is still pending when a refresh starts.
    let startup = fake.reads.lock().unwrap().pop().unwrap();
    let refreshed = cx.update(refresh);
    complete(&fake.reads, GRANTED);
    cx.run_until_parked();
    assert_eq!(refreshed.await, GRANTED);
    startup(Status::NotDetermined);
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| status(cx)), Some(GRANTED));
}

#[gpui::test]
async fn unbundled_never_reaches_the_center_but_badges(cx: &mut TestAppContext) {
    let fake = setup(cx, false);
    assert_eq!(cx.update(|cx| status(cx)), Some(Status::Unavailable));
    let opted = cx.update(opt_in);
    assert_eq!(opted.await, Ok(Status::Unavailable));
    assert!(fake.requests.lock().unwrap().is_empty());
    assert!(fake.reads.lock().unwrap().is_empty());
    let outcome = cx.update(|cx| post(cx, &tag("s1"), "chasm", "Waiting"));
    assert_eq!(outcome, PostOutcome::Unavailable);

    // No response handler was registered, so a click can't arrive.
    click(cx, &tag("s1").encode());
    assert_eq!(
        cx.update(|cx| cx.global::<Notifications>().pending_clicks.len()),
        0
    );

    cx.update(|cx| set_badge(cx, 3));
    assert_eq!(cx.update(|cx| badge_label(cx)), Some("3".into()));
    cx.update(|cx| set_badge(cx, 0));
    assert_eq!(cx.update(|cx| badge_label(cx)), None);
}

#[gpui::test]
async fn clicks_before_a_handler_wait_and_foreign_ones_drop(cx: &mut TestAppContext) {
    setup(cx, true);
    click(cx, &tag("early").encode());
    click(cx, "something-else");
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: tag("button").encode().into(),
        action_id: Some("open".into()),
    });

    let seen = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        let seen = seen.clone();
        on_click(cx, move |tag, _| {
            seen.borrow_mut().push(tag.session().to_owned())
        });
    });
    assert_eq!(*seen.borrow(), ["early"]);

    click(cx, &tag("late").encode());
    assert_eq!(*seen.borrow(), ["early", "late"]);
}

#[gpui::test]
async fn a_view_can_register_from_its_constructor(cx: &mut TestAppContext) {
    struct Probe(Vec<String>);
    setup(cx, true);
    click(cx, &tag("cold").encode());
    let probe = cx.new(|cx: &mut gpui::Context<Probe>| {
        let this = cx.entity().downgrade();
        on_click(cx, move |tag, cx| {
            this.update(cx, |probe, _| probe.0.push(tag.session().to_owned()))
                .unwrap();
        });
        Probe(Vec::new())
    });
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&probe, |probe, _| probe.0.clone()), ["cold"]);
}

#[gpui::test]
async fn pending_clicks_keep_the_newest(cx: &mut TestAppContext) {
    setup(cx, true);
    for n in 0..PENDING_CLICKS + 2 {
        click(cx, &tag(&n.to_string()).encode());
    }
    let seen = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        let seen = seen.clone();
        on_click(cx, move |tag, _| {
            seen.borrow_mut().push(tag.session().to_owned())
        });
    });
    assert_eq!(seen.borrow().len(), PENDING_CLICKS);
    assert_eq!(seen.borrow()[0], "2");
}
