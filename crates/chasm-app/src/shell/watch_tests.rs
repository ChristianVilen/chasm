//! The palette's "Watches…": the profile's watches, paused ones too, with
//! a count of the paused beside the entry, each opening its chat.

use chasm_protocol::{
    FetchBody, FetchReq, WatchId, WatchLifetime, WatchPause, WatchScope, WatchState, WatchSummary,
    WatchTrigger,
};
use gpui::{TestAppContext, VisualTestContext};

use super::subagent_tests::shown;
use super::tests::id;
use super::*;
use crate::palette::{List, Palette};
use crate::prefix::{Cmd, Run};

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

fn palette(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<Palette> {
    shell.read_with(cx, |shell, _| {
        let open = shell.chooser.as_ref().expect("the palette is open");
        open.view.clone().downcast::<Palette>().unwrap()
    })
}

#[gpui::test]
fn the_palette_lists_the_profile_s_watches_paused_ones_too(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    cx.dispatch_action(Run(Cmd::CommandPalette));
    cx.run_until_parked();
    // It asks for the watches of the profile shown.
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let asked: Vec<_> = hub.read_with(cx, |hub, _| {
        (hub.asked().iter())
            .filter_map(|(fetch, req)| match req {
                FetchReq::Watches {
                    scope: WatchScope::Profile { profile },
                } => Some((*fetch, profile.clone())),
                _ => None,
            })
            .collect()
    });
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, "work");
    let palette = palette(&shell, cx);
    // While they are on their way, nothing is counted.
    assert_eq!(palette.read_with(cx, |p, _| p.paused_watches()), 0);
    let paused = WatchState::Paused {
        reason: WatchPause::Blocked {
            detail: "sign in".into(),
        },
        since_ms: 0,
    };
    let watches = vec![
        watch(0, "w1", WatchState::Active {}),
        watch(1, "w2", paused),
    ];
    hub.update(cx, |hub, cx| {
        hub.answer(asked[0].0, Ok(FetchBody::Watches { watches }), cx)
    });
    cx.run_until_parked();
    assert_eq!(palette.read_with(cx, |p, _| p.paused_watches()), 1);
    // The row that lists them says so, once it is in view.
    cx.simulate_input("watches");
    cx.run_until_parked();
    assert!(cx.debug_bounds("palette-watches-paused").is_some());
    // Listed, both show, the paused one with why.
    palette.update(cx, |p, cx| p.show(Some(List::Watches), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("palette-watch-w1").is_some());
    assert!(cx.debug_bounds("palette-watch-w2").is_some());
    // The paused one's row leads with its reason, its details in full.
    let listed = palette.read_with(cx, |p, _| p.watch_list().to_vec());
    assert_eq!(listed[1].status, "Paused: a source is blocked");
    assert_eq!(listed[1].detail, "Paused: a source is blocked (sign in)");
    assert!(listed[1].warns);
    assert_eq!(listed[0].status, "Every 15 minutes");
    // Chosen, it opens the chat it checks for.
    let at = cx.debug_bounds("palette-watch-w2").unwrap().center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.chooser.is_none()));
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.selected()),
        Some(Selection::Agent(id(1)))
    );
    // Its popover opens once the chat lists the watch.
    let mut live = crate::chat::tests::live(2, "");
    live.watches = vec![watch(1, "w2", WatchState::Active {})];
    serve_live(cx, 1, live, 1);
    let popover = format!("watch-popover-{}", id::<chasm_model::SessionId>(1));
    assert!(drawn(cx, &popover).is_some());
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
    cx.run_until_parked();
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
    cx.run_until_parked();
}

/// The watch actions sent so far, as `kind watch`.
fn watch_actions(cx: &mut VisualTestContext) -> Vec<String> {
    use chasm_protocol::Action;
    (super::tests::acted(cx).into_iter())
        .filter_map(|(_, a)| match a {
            Action::StopWatch { watch, .. } => Some(format!("stop {}", watch.0)),
            Action::PauseWatch { watch, .. } => Some(format!("pause {}", watch.0)),
            Action::ResumeWatch { watch, .. } => Some(format!("resume {}", watch.0)),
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
fn the_header_counts_watches_and_its_popover_controls_them(cx: &mut TestAppContext) {
    use crate::chat::watches::tests::detail;
    let (_, cx) = shown(cx);
    let active = watch(0, "w1", WatchState::Active {});
    let paused = watch(
        0,
        "w2",
        WatchState::Paused {
            reason: WatchPause::Failures {
                count: 3,
                last: "exit 1".into(),
            },
            since_ms: 0,
        },
    );
    let mut live = crate::chat::tests::live(2, "");
    live.watches = vec![active.clone(), paused.clone()];
    serve_live(cx, 0, live, 1);
    let mark = format!("header-watches-{}", id::<chasm_model::SessionId>(0));
    assert!(drawn(cx, &mark).is_some());
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    // Their cards ask what each runs, once.
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 2);
    for ((fetch, _), watch) in asked.into_iter().zip([&active, &paused]) {
        let body = FetchBody::Watch {
            watch: Box::new(detail(watch)),
        };
        hub.update(cx, |hub, cx| hub.answer(fetch, Ok(body), cx));
    }
    cx.run_until_parked();
    // The popover asks how each is doing now.
    click(cx, &mark);
    let asked = watch_fetches(cx)[2..].to_vec();
    assert_eq!(
        asked.iter().map(|(_, w)| w.as_str()).collect::<Vec<_>>(),
        ["w1", "w2"]
    );
    let mut checked = detail(&active);
    checked.runs = vec![chasm_protocol::WatchRun {
        id: chasm_protocol::WatchRunId(1),
        started_ms: 0,
        ended_ms: Some(1),
        outcome: Some(chasm_protocol::WatchRunOutcome::Failed {
            stage: chasm_protocol::WatchStage::Lookup {},
            reason: "exit 1".into(),
        }),
    }];
    hub.update(cx, |hub, cx| {
        let body = FetchBody::Watch {
            watch: Box::new(checked),
        };
        hub.answer(asked[0].0, Ok(body), cx)
    });
    cx.run_until_parked();
    assert!(drawn(cx, "watch-status-w1").is_some());
    assert!(drawn(cx, "watch-status-w2").is_some());
    // The active one pauses, the paused one resumes, either stops.
    assert!(drawn(cx, "watch-resume-w1").is_none());
    assert!(drawn(cx, "watch-pause-w2").is_none());
    click(cx, "watch-pause-w1");
    click(cx, "watch-resume-w2");
    assert_eq!(watch_actions(cx), ["pause w1", "resume w2"]);
}

#[gpui::test]
fn stop_in_the_popover_stops_the_watch(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx);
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
    let (_, cx) = shown(cx);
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
        cx.run_until_parked();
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
