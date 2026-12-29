//! End-to-end GPUI tests for the one-time banner offer in `Notifier`:
//! offered once on return, never after "No thanks" or enabling banners,
//! skipped while `Unavailable` / `Denied` until available, and at most
//! once across several windows.

use std::time::Duration;

use chasm_client::{ConnState, Event};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_protocol::{AttentionReason, EffectiveAttention, ServerMsg, SessionStatus, SubId, Topic};
use chasm_ui::notify::{self, Status};
use gpui::{TestAppContext, VisualContext as _, VisualTestContext};

use super::*;
use crate::chat::banner_offer::{BannerOffer, Offer, OfferCause};
use crate::fixtures::{id, session};
use crate::shell::sidebar_view::tests::{index_events, mount};
use crate::shell::tests::workspace_events;
use crate::sync::SyncHub;

fn finished(n: u8, cause: &str) -> Row {
    let Row::Session(mut row) = session(n, "/w", None, SessionStatus::Idle {}) else {
        unreachable!()
    };
    let reason = AttentionReason::TurnCompleted {};
    row.effective_attention = Some(EffectiveAttention {
        rank: reason.rank(),
        reason,
        cause_id: cause.into(),
        cause_ms: 1,
    });
    Row::Session(row)
}

fn calm(n: u8) -> Row {
    session(n, "/w", None, SessionStatus::Idle {})
}

fn raised(n: u8, cause: &str) -> Event {
    Event::Attention {
        cause_id: cause.into(),
        session: id(n),
        at_ms: 1,
        reason: None,
    }
}

fn current_offer(cx: &mut VisualTestContext) -> Option<Offer> {
    cx.update(|_, cx| cx.try_global::<BannerOffer>().and_then(|g| g.offer.clone()))
}

fn activate(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked_with_frame();
}

fn open_chat(shell: &Entity<Shell>, n: u8, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| {
        s.open_from_banner(Selection::Agent(id(n)), window, cx)
    });
    cx.run_until_parked_with_frame();
}

fn publish_index(rows: Vec<Row>, sub: u32, cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let handle = hub.handle(&Topic::Index {}).unwrap();
        let events = index_events(handle, true, 0, rows)
            .into_iter()
            .map(|e| match e {
                Event::Resubscribed { handle, .. } => Event::Resubscribed {
                    handle,
                    sub: SubId(sub),
                },
                Event::Topic {
                    handle,
                    msg: ServerMsg::Snapshot { seq, body, .. },
                } => Event::Topic {
                    handle,
                    msg: ServerMsg::Snapshot {
                        sub: SubId(sub),
                        seq,
                        body,
                    },
                },
                other => other,
            })
            .collect();
        hub.apply_events(events, cx);
    });
    cx.run_until_parked_with_frame();
}

fn raise_and_flush(events: Vec<Event>, cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.advance_clock(policy::COALESCE + Duration::from_millis(20));
    cx.run_until_parked_with_frame();
}

fn setup(
    cx: &mut TestAppContext,
    dir: &std::path::Path,
    status: Status,
) -> (Entity<Shell>, WindowHandle<Root>, VisualTestContext) {
    let (shell, mut window_cx) = mount(cx);
    let cx = &mut window_cx;
    let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir, 0);
    let root = cx.update(|window, cx| {
        notify::init_stand_in(cx, status);
        Notifier::init(&paths, cx);
        window.window_handle().downcast::<Root>().unwrap()
    });
    cx.cx.update(|cx| Notifier::attach(root, cx));
    let workspace = workspace_events(cx, 0, vec![]);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        hub.apply_events(workspace, cx);
        hub.apply_events(vec![Event::State(ConnState::Ready)], cx);
    });
    cx.run_until_parked_with_frame();
    (shell, root, window_cx)
}

#[gpui::test]
fn offered_once_on_return_and_retired_by_decline(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell, root, mut cx) = setup(cx, dir.path(), Status::NotDetermined);
    let cx = &mut cx;

    publish_index(vec![calm(1), calm(2), calm(3)], 10, cx);
    open_chat(&shell, 3, cx);
    cx.deactivate_window();
    cx.run_until_parked_with_frame();

    // Agents 1 and 2 finish while another app is in front.
    publish_index(vec![finished(1, "c1"), finished(2, "c2"), calm(3)], 11, cx);
    raise_and_flush(vec![raised(1, "c1"), raised(2, "c2")], cx);
    assert!(current_offer(cx).is_none(), "no offer while away");

    // Return to Chasm with chat 3 open: nothing shows in chat 3.
    activate(cx);
    assert!(current_offer(cx).is_none());

    // Open chat 2 first: offer commits to chat 2 only.
    open_chat(&shell, 2, cx);
    let offer = current_offer(cx).expect("offer commits to first opened candidate");
    assert_eq!(offer.session, id(2));
    assert_eq!(offer.cause, OfferCause::Finished);

    // Switching to chat 1 keeps the offer committed to chat 2.
    open_chat(&shell, 1, cx);
    assert_eq!(current_offer(cx).unwrap().session, id(2));

    // Clicking "No thanks" retires the offer and shows the Settings toast.
    cx.cx.update(Notifier::decline_offer);
    cx.run_until_parked_with_frame();
    assert!(current_offer(cx).is_none());
    assert!(
        shell
            .read_with(cx, |s, _| s.active_toasts())
            .iter()
            .any(|t| t == "You can turn on notification banners in Settings.")
    );

    // A fresh Notifier after restart stays retired and never offers again.
    let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
    cx.cx.update(|cx| {
        Notifier::init(&paths, cx);
        Notifier::attach(root, cx);
    });
    cx.deactivate_window();
    cx.run_until_parked_with_frame();
    publish_index(vec![finished(1, "c3"), calm(2), calm(3)], 12, cx);
    raise_and_flush(vec![raised(1, "c3")], cx);
    activate(cx);
    open_chat(&shell, 1, cx);
    assert!(current_offer(cx).is_none(), "never offered after No thanks");
}

#[gpui::test]
fn accept_turns_on_directly_and_never_reoffers(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell, _root, mut cx) = setup(cx, dir.path(), Status::NotDetermined);
    let cx = &mut cx;

    cx.update(|_, cx| notify::set_stand_in_hold_auth(cx, true));
    publish_index(vec![calm(1)], 10, cx);
    open_chat(&shell, 1, cx);
    cx.deactivate_window();
    cx.run_until_parked_with_frame();

    publish_index(vec![finished(1, "c1")], 11, cx);
    raise_and_flush(vec![raised(1, "c1")], cx);
    activate(cx);
    assert!(current_offer(cx).is_some());

    // Accepting skips ask_to_enable's dialog and goes straight to the OS request.
    cx.cx.update(Notifier::accept_offer);
    cx.run_until_parked_with_frame();
    assert!(!cx.cx.platform().has_pending_prompt());
    let asking = current_offer(cx).expect("card stays in asking state while OS prompts");
    assert!(asking.asking);
    assert!(cx.update(|_, cx| notify::stand_in_asking(cx)));

    // Grant permission: offer retires, banners are on, toast confirms.
    cx.update(|_, cx| {
        notify::answer_stand_in_auth(
            cx,
            Status::Authorized {
                alerts: true,
                badges: true,
            },
        )
    });
    cx.run_until_parked_with_frame();
    assert!(current_offer(cx).is_none());
    assert_eq!(cx.update(|_, cx| Notifier::enabled(cx)), Some(true));
    assert!(
        shell
            .read_with(cx, |s, _| s.active_toasts())
            .iter()
            .any(|t| t == "Notification banners are on.")
    );

    // Turning banners off later never re-triggers the offer.
    cx.cx.update(|cx| {
        Notifier::global(cx).update(cx, |n, cx| n.set_enabled(false, cx));
    });
    cx.deactivate_window();
    cx.run_until_parked_with_frame();
    publish_index(vec![finished(1, "c2")], 12, cx);
    raise_and_flush(vec![raised(1, "c2")], cx);
    activate(cx);
    assert!(current_offer(cx).is_none());
}

#[gpui::test]
fn turning_banners_on_elsewhere_retires_a_waiting_offer(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell, _root, mut cx) = setup(cx, dir.path(), Status::NotDetermined);
    let cx = &mut cx;

    publish_index(vec![calm(1)], 10, cx);
    open_chat(&shell, 1, cx);
    cx.deactivate_window();
    cx.run_until_parked_with_frame();

    publish_index(vec![finished(1, "c1")], 11, cx);
    raise_and_flush(vec![raised(1, "c1")], cx);
    activate(cx);
    assert!(current_offer(cx).is_some());

    // Turning banners on via Settings/menu retires the offer.
    cx.cx.update(|cx| {
        Notifier::global(cx).update(cx, |n, cx| n.set_enabled(true, cx));
    });
    cx.run_until_parked_with_frame();
    assert!(current_offer(cx).is_none());
}

#[gpui::test]
fn skipped_when_unavailable_or_denied_until_available(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell, _root, mut cx) = setup(cx, dir.path(), Status::Unavailable);
    let cx = &mut cx;

    publish_index(vec![calm(1)], 10, cx);
    open_chat(&shell, 1, cx);

    // Unavailable: away finish produces no offer.
    cx.deactivate_window();
    cx.run_until_parked_with_frame();
    publish_index(vec![finished(1, "c1")], 11, cx);
    raise_and_flush(vec![raised(1, "c1")], cx);
    activate(cx);
    assert!(current_offer(cx).is_none());

    // Denied: away finish still produces no offer.
    cx.update(|_, cx| notify::set_stand_in_status(cx, Status::Denied));
    cx.deactivate_window();
    cx.run_until_parked_with_frame();
    publish_index(vec![finished(1, "c2")], 12, cx);
    raise_and_flush(vec![raised(1, "c2")], cx);
    activate(cx);
    assert!(current_offer(cx).is_none());

    // Later becomes possible: a subsequent away finish offers once.
    cx.update(|_, cx| notify::set_stand_in_status(cx, Status::NotDetermined));
    cx.deactivate_window();
    cx.run_until_parked_with_frame();
    publish_index(vec![finished(1, "c3")], 13, cx);
    raise_and_flush(vec![raised(1, "c3")], cx);
    activate(cx);
    assert_eq!(current_offer(cx).map(|o| o.session), Some(id(1)));
}

#[gpui::test]
fn offered_at_most_once_across_several_windows(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shell1, _root1, mut cx1) = setup(cx, dir.path(), Status::NotDetermined);
    let paths = ChannelPaths::new(Channel::parse("test").unwrap(), dir.path(), 0);
    // Open a second Root window on the same channel.
    let (root2, mut cx2) = cx.add_window_view(|window, cx| Root::new(paths.clone(), window, cx));
    let shell2 = root2.read_with(&cx2, |r, _| r.shell().clone());
    let root2_handle = cx2.window_handle().downcast::<Root>().unwrap();
    cx1.cx.update(|cx| Notifier::attach(root2_handle, cx));

    publish_index(vec![calm(1), calm(2)], 10, &mut cx1);
    open_chat(&shell1, 1, &mut cx1);
    open_chat(&shell2, 2, &mut cx2);

    // Both windows inactive: both agents finish while away.
    cx1.deactivate_window();
    cx2.deactivate_window();
    cx1.run_until_parked_with_frame();
    cx2.run_until_parked_with_frame();
    publish_index(vec![finished(1, "c1"), finished(2, "c2")], 11, &mut cx1);
    raise_and_flush(vec![raised(1, "c1"), raised(2, "c2")], &mut cx1);

    // Activate window 2 first: commits ONLY to session 2.
    activate(&mut cx2);
    let offer = current_offer(&mut cx1).expect("committed to window 2's session");
    assert_eq!(offer.session, id(2));

    // Activating window 1 too still keeps the single offer on session 2.
    activate(&mut cx1);
    assert_eq!(current_offer(&mut cx1).unwrap().session, id(2));

    // Declining clears the offer everywhere.
    cx1.cx.update(Notifier::decline_offer);
    cx1.run_until_parked_with_frame();
    assert!(current_offer(&mut cx1).is_none());
}
