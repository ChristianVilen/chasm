//! The palette's "Watches…": the profile's watches, paused ones too, with
//! a count of the paused beside the entry, each opening its chat.

use chasm_protocol::{
    FetchBody, FetchReq, WatchId, WatchLifetime, WatchPause, WatchRev, WatchScope, WatchState,
    WatchSummary, WatchTrigger,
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
        rev: WatchRev(1),
        confirmed: Some(WatchRev(1)),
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
    live.watches = vec![active.clone(), paused];
    serve_live(cx, 0, live, 1);
    let mark = format!("header-watches-{}", id::<chasm_model::SessionId>(0));
    assert!(drawn(cx, &mark).is_some());
    // Nothing is fetched until the popover opens.
    assert!(watch_fetches(cx).is_empty());
    click(cx, &mark);
    let asked = watch_fetches(cx);
    assert_eq!(
        asked.iter().map(|(_, w)| w.as_str()).collect::<Vec<_>>(),
        ["w1", "w2"]
    );
    let mut checked = detail(&active, vec![]);
    checked.runs = vec![chasm_protocol::WatchRun {
        id: chasm_protocol::WatchRunId(1),
        started_ms: 0,
        ended_ms: Some(1),
        outcome: Some(chasm_protocol::WatchRunOutcome::Failed {
            stage: chasm_protocol::WatchStage::Lookup {},
            reason: "exit 1".into(),
        }),
    }];
    let hub = cx.update(|_, cx| SyncHub::global(cx));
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

#[gpui::test]
fn a_changed_program_resumes_like_one_paused_by_hand(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx);
    let changed = watch(
        0,
        "w1",
        WatchState::Paused {
            reason: WatchPause::ExecutableChanged {
                path: "/opt/tools/feed".into(),
            },
            since_ms: 0,
        },
    );
    let by_hand = watch(
        0,
        "w2",
        WatchState::Paused {
            reason: WatchPause::User {},
            since_ms: 0,
        },
    );
    let mut live = crate::chat::tests::live(2, "");
    live.watches = vec![changed, by_hand];
    serve_live(cx, 0, live, 1);
    click(
        cx,
        &format!("header-watches-{}", id::<chasm_model::SessionId>(0)),
    );
    // Resume takes the program as it is now.
    assert!(drawn(cx, "watch-no-resume-w1").is_none());
    assert!(drawn(cx, "watch-stop-w1").is_some());
    assert!(drawn(cx, "watch-no-resume-w2").is_none());
    click(cx, "watch-resume-w1");
    click(cx, "watch-resume-w2");
    assert_eq!(watch_actions(cx), ["resume w1", "resume w2"]);
}

/// Resuming may pin a watch's programs again at the same revision: a
/// detail held from while it was paused, or arriving from then, is asked
/// for again once the chat lists it running, whichever view resumed it.
#[gpui::test]
fn a_resumed_watch_s_detail_is_asked_for_again(cx: &mut TestAppContext) {
    use crate::chat::watches::tests::detail;
    let (shell, cx) = shown(cx);
    let paused = watch(
        0,
        "w1",
        WatchState::Paused {
            reason: WatchPause::ExecutableChanged {
                path: "/usr/local/bin/feed".into(),
            },
            since_ms: 0,
        },
    );
    let active = watch(0, "w1", WatchState::Active {});
    let list = |w: &WatchSummary, sub, cx: &mut VisualTestContext| {
        let mut live = crate::chat::tests::live(2, "");
        live.watches = vec![w.clone()];
        serve_live(cx, 0, live, sub);
    };
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let answer = |fetch, of: &WatchSummary, sha: &str, cx: &mut VisualTestContext| {
        let mut d = detail(of, vec![]);
        d.spec.executables[0].as_mut().unwrap().sha256 = sha.into();
        hub.update(cx, |hub, cx| {
            let body = FetchBody::Watch { watch: Box::new(d) };
            hub.answer(fetch, Ok(body), cx)
        });
        cx.run_until_parked();
    };
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    let held = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| {
            (chat.held_executables(&WatchId("w1".into())))
                .map(|e| e[0].as_ref().unwrap().sha256.clone())
        })
    };
    let mark = format!("header-watches-{}", id::<chasm_model::SessionId>(0));

    // Held from while it was paused, with the popover since closed.
    list(&paused, 1, cx);
    click(cx, &mark);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 1);
    answer(asked[0].0, &paused, "old", cx);
    assert_eq!(held(cx).as_deref(), Some("old"));
    chat.update(cx, |chat, cx| chat.set_watch_menu(false, cx));
    list(&active, 2, cx);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 2, "{asked:?}");
    answer(asked[1].0, &active, "new", cx);
    assert_eq!(held(cx).as_deref(), Some("new"));

    // On its way while it was paused, and answered as paused once it runs.
    list(&paused, 3, cx);
    click(cx, &mark);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 3, "{asked:?}");
    list(&active, 4, cx);
    assert_eq!(watch_fetches(cx).len(), 3);
    answer(asked[2].0, &paused, "old", cx);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 4, "{asked:?}");
    answer(asked[3].0, &active, "newer", cx);
    assert_eq!(held(cx).as_deref(), Some("newer"));
    assert_eq!(watch_fetches(cx).len(), 4);
}
