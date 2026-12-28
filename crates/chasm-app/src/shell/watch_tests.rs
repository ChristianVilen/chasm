//! The watches in a chat's header popover.

use chasm_protocol::{
    FetchBody, FetchReq, WatchId, WatchLifetime, WatchPause, WatchState, WatchSummary, WatchTrigger,
};
use gpui::{TestAppContext, VisualTestContext};

use super::subagent_tests::shown;
use super::tests::id;
use super::*;

fn watch(n: u8, watch: &str, state: WatchState) -> WatchSummary {
    WatchSummary {
        id: WatchId(watch.into()),
        session: id(n),
        profile: "work".into(),
        title: format!("Watch {watch}"),
        state,
        trigger: WatchTrigger::New {},
        lifetime: WatchLifetime::Ongoing {},
        repeat: chasm_protocol::Repeat::Every { every_ms: 900_000 },
        model: None,
        created_ms: 0,
        next_ms: None,
        last_attempt_ms: None,
        last_ok_ms: None,
        attempts: 0,
        failures: 0,
        max_runs: None,
        expires_ms: None,
        findings: 0,
        baselined: false,
    }
}

/// Serves session `n`'s chat `live` again, as a fresh snapshot.
pub(super) fn serve_live(
    cx: &mut VisualTestContext,
    n: u8,
    live: chasm_protocol::LiveSnapshot,
    sub: u32,
) {
    use chasm_client::Event;
    use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let handle = hub.read_with(cx, |hub, _| {
        hub.handle(&Topic::Live { session: id(n) }).unwrap()
    });
    let sub = SubId(900 + sub);
    let body = TopicSnapshot::Live {
        live: Box::new(live),
    };
    let events = vec![
        Event::Resubscribed { handle, sub },
        Event::Topic {
            handle,
            msg: ServerMsg::Snapshot { sub, seq: 0, body },
        },
    ];
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked_with_frame();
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
    cx.run_until_parked_with_frame();
}

/// The watch actions sent so far, as `kind watch`.
fn watch_actions(cx: &mut VisualTestContext) -> Vec<String> {
    use chasm_protocol::Action;
    (super::tests::acted(cx).into_iter())
        .filter_map(|(_, a)| match a {
            Action::StopWatch { watch, .. } => Some(format!("stop {}", watch.0)),
            _ => None,
        })
        .collect()
}

/// The `FetchReq::Watch` asked so far, with the watch each asks.
fn watch_fetches(cx: &mut VisualTestContext) -> Vec<(chasm_protocol::FetchId, String)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        (hub.asked().iter())
            .filter_map(|(fetch, req)| match req {
                FetchReq::Watch { watch, .. } => Some((*fetch, watch.0.clone())),
                _ => None,
            })
            .collect()
    })
}

#[gpui::test]
fn stop_in_the_popover_stops_the_watch(cx: &mut TestAppContext) {
    let (_, mut cx) = shown(cx);
    let cx = &mut cx;
    let mut live = crate::chat::tests::live(2, "");
    live.watches = vec![watch(0, "w1", WatchState::Active {})];
    serve_live(cx, 0, live, 1);
    click(
        cx,
        &format!("header-watches-{}", id::<chasm_model::SessionId>(0)),
    );
    click(cx, "watch-stop-w1");
    assert_eq!(watch_actions(cx), ["stop w1"]);
}

/// A watch's change while its detail is on its way has it asked for again:
/// the reply may be from before it.
#[gpui::test]
fn a_change_during_a_fetch_is_fetched_too(cx: &mut TestAppContext) {
    use crate::chat::watches::tests::detail;
    let (_, mut cx) = shown(cx);
    let cx = &mut cx;
    let paused = watch(
        0,
        "w1",
        WatchState::Paused {
            reason: WatchPause::User {},
            since_ms: 0,
        },
    );
    let list = |w: &WatchSummary, sub, cx: &mut VisualTestContext| {
        let mut live = crate::chat::tests::live(2, "");
        live.watches = vec![w.clone()];
        serve_live(cx, 0, live, sub);
    };
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let answer = |n: usize, cx: &mut VisualTestContext| {
        let fetch = watch_fetches(cx)[n].0;
        let body = FetchBody::Watch {
            watch: Box::new(detail(&paused)),
        };
        hub.update(cx, |hub, cx| hub.answer(fetch, Ok(body), cx));
        cx.run_until_parked_with_frame();
    };
    list(&paused, 1, cx);
    answer(0, cx);
    click(
        cx,
        &format!("header-watches-{}", id::<chasm_model::SessionId>(0)),
    );
    assert_eq!(watch_fetches(cx).len(), 2);
    // Resumed before the reply: none is asked beside it, one after it.
    list(&watch(0, "w1", WatchState::Active {}), 2, cx);
    assert_eq!(watch_fetches(cx).len(), 2);
    answer(1, cx);
    assert_eq!(watch_fetches(cx).len(), 3);
    answer(2, cx);
    assert_eq!(watch_fetches(cx).len(), 3);
}
