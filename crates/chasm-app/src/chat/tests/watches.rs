//! A running watch's card in the chat: what it checks, and Pause, Resume
//! and Stop.

use chasm_protocol::{Action, FetchBody, FetchReq, WatchPause, WatchState};

use super::*;
use crate::chat::watches::tests::{detail, summary};

/// The `FetchReq::Watch` asked so far, by ID, with the watch each asks.
fn watch_fetches(cx: &mut VisualTestContext) -> Vec<(chasm_protocol::FetchId, String)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        (hub.asked().iter())
            .filter_map(|(id, req)| match req {
                FetchReq::Watch { watch, .. } => Some((*id, watch.0.clone())),
                _ => None,
            })
            .collect()
    })
}

fn answer(cx: &mut VisualTestContext, id: chasm_protocol::FetchId, body: FetchBody) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.answer(id, Ok(body), cx));
    find::tests::frames(cx);
}

/// Where `selector` is drawn, if it is.
fn drawn(cx: &mut VisualTestContext, selector: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = drawn(cx, selector)
        .unwrap_or_else(|| panic!("{selector} isn't drawn"))
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
}

/// The watch actions sent so far, as `kind watch`.
fn watch_actions(cx: &mut VisualTestContext) -> Vec<String> {
    (acted(cx).into_iter())
        .filter_map(|a| match a {
            Action::PauseWatch { watch, .. } => Some(format!("pause {}", watch.0)),
            Action::ResumeWatch { watch, .. } => Some(format!("resume {}", watch.0)),
            Action::StopWatch { watch, .. } => Some(format!("stop {}", watch.0)),
            _ => None,
        })
        .collect()
}

fn mounted(cx: &mut TestAppContext) -> (Vec<Entity<ChatView>>, &mut VisualTestContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    for n in 1..=3 {
        serve_timeline(cx, n, vec![reply(1, "reply", ItemStatus::Complete)]);
    }
    cx.update(|window, _| window.activate_window());
    find::tests::frames(cx);
    (chats, cx)
}

/// Lists `watch` in the first chat, as its `sub`th snapshot.
fn list(cx: &mut VisualTestContext, watch: &chasm_protocol::WatchSummary, sub: u64) {
    let mut l = live(2, "");
    l.watches = vec![watch.clone()];
    serve_live(cx, vec![(1, l)], sub);
    find::tests::frames(cx);
}

/// chasmd's reply to the latest action: done.
fn ack_last(cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let (action_id, _) = *hub.acted().last().expect("an action");
        let result = chasm_protocol::ActResult::Done {
            created: None,
            draft_rev: None,
        };
        hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx);
    });
    find::tests::frames(cx);
}

#[gpui::test]
fn a_running_watch_shows_what_it_runs_until_it_ends(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let mut watch = summary("w1", WatchState::Active {});
    list(cx, &watch, 1);
    // The card shows at once, and asks for what the watch runs.
    assert!(drawn(cx, "watch-card-w1").is_some());
    assert!(drawn(cx, "watch-card-w1-command-0").is_none());
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 1);
    let body = FetchBody::Watch {
        watch: Box::new(detail(&watch)),
    };
    answer(cx, asked[0].0, body);
    assert!(drawn(cx, "watch-card-w1-command-0").is_some());

    click(cx, "watch-card-w1-pause");
    assert_eq!(watch_actions(cx), ["pause w1"]);
    ack_last(cx);
    watch.state = WatchState::Paused {
        reason: WatchPause::User {},
        since_ms: 0,
    };
    list(cx, &watch, 2);
    assert!(drawn(cx, "watch-card-w1-pause").is_none());
    click(cx, "watch-card-w1-resume");
    ack_last(cx);
    click(cx, "watch-card-w1-stop");
    assert_eq!(watch_actions(cx), ["pause w1", "resume w1", "stop w1"]);
    // What it runs never changes, so it isn't asked for again.
    assert_eq!(watch_fetches(cx).len(), 1);

    watch.state = WatchState::Ended {
        reason: chasm_protocol::WatchEnd::Stopped {},
        at_ms: 0,
    };
    list(cx, &watch, 3);
    assert!(drawn(cx, "watch-card-w1").is_none());
}

#[gpui::test]
fn a_watch_whose_spec_fails_to_load_can_still_be_stopped(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    list(cx, &summary("w1", WatchState::Active {}), 1);
    let asked = watch_fetches(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        hub.answer(asked[0].0, Err(chasm_protocol::FetchError::NotFound {}), cx)
    });
    find::tests::frames(cx);
    click(cx, "watch-card-w1-stop");
    assert_eq!(watch_actions(cx), ["stop w1"]);
}

#[gpui::test]
fn a_paused_watch_out_of_checks_offers_only_stop(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let mut watch = summary(
        "w1",
        WatchState::Paused {
            reason: WatchPause::User {},
            since_ms: 0,
        },
    );
    watch.max_runs = Some(3);
    watch.attempts = 3;
    list(cx, &watch, 1);
    assert!(drawn(cx, "watch-card-w1-resume").is_none());
    assert!(drawn(cx, "watch-card-w1-stop").is_some());
}
