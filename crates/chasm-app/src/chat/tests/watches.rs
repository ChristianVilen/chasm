//! A draft watch's setup card in the chat, which starts only the
//! revision it shows and only without problems.

use chasm_protocol::{Action, FetchBody, FetchReq, WatchKey, WatchRev, WatchSeed, WatchState};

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

/// The watch actions sent so far, as `Kind watch rev`.
fn watch_actions(cx: &mut VisualTestContext) -> Vec<String> {
    acted(cx)
        .into_iter()
        .filter_map(|a| match a {
            Action::ConfirmWatch { watch, rev, .. } => {
                Some(format!("confirm {} {}", watch.0, rev.0))
            }
            Action::StopWatch { watch, .. } => Some(format!("stop {}", watch.0)),
            Action::ReviseWatch {
                watch,
                base,
                proposal,
                ..
            } => Some(format!(
                "revise {} {} {}",
                watch.0,
                base.0,
                (proposal.model.as_ref())
                    .map_or("none".into(), |m| format!("{}/{}", m.harness, m.model))
            )),
            _ => None,
        })
        .collect()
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

/// The menu row of Claude's alias `model`, below its heading, in a chat
/// whose agent lists no models.
fn claude_item(model: &str) -> String {
    let at = ["haiku", "sonnet", "opus"]
        .iter()
        .position(|m| *m == model)
        .expect("a Claude alias");
    format!("menu-item-{}", at + 1)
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

#[gpui::test]
fn a_draft_starts_only_the_revision_shown_and_only_without_problems(cx: &mut TestAppContext) {
    let (chats, cx) = mounted(cx);
    let draft = summary("w1", WatchState::Draft {});
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l.clone())], 1);
    find::tests::frames(cx);
    // The card shows at once, and asks for the draft's spec.
    assert!(drawn(cx, "watch-setup-w1").is_some());
    assert!(chats[0].read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .any(|r| matches!(&r.key, RowKey::WatchSetup(id) if id.0 == "w1"))
    }));
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 1);
    // Unloaded, there is nothing to start.
    assert!(drawn(cx, "watch-start-w1").is_none());
    // A problem leaves Start disabled: pressed, it sends nothing.
    let problem = "haiku isn't available on this profile".to_owned();
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(detail(&draft, vec![problem])),
        },
    );
    assert!(drawn(cx, "watch-setup-w1-command-0").is_some());
    click(cx, "watch-start-w1");
    assert_eq!(watch_actions(cx), Vec::<String>::new());
    // Revised without the problem, the card asks for revision 2's spec
    // and starts revision 2.
    let mut revised = draft.clone();
    revised.rev = WatchRev(2);
    l.watches = vec![revised.clone()];
    serve_live(cx, vec![(1, l.clone())], 2);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 2);
    // Until it is in, the card shows no Start for revision 1.
    assert!(drawn(cx, "watch-start-w1").is_none());
    answer(
        cx,
        asked[1].0,
        FetchBody::Watch {
            watch: Box::new(detail(&revised, vec![])),
        },
    );
    click(cx, "watch-start-w1");
    assert_eq!(watch_actions(cx), ["confirm w1 2"]);
    // Started, its card goes.
    let mut started = revised;
    started.state = WatchState::Active {};
    started.confirmed = Some(WatchRev(2));
    l.watches = vec![started];
    serve_live(cx, vec![(1, l)], 3);
    find::tests::frames(cx);
    assert!(drawn(cx, "watch-setup-w1").is_none());
}

#[gpui::test]
fn the_card_counts_known_and_ignored_items_without_a_toggle(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let draft = summary("w1", WatchState::Draft {});
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l)], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    let mut known = detail(&draft, vec![]);
    let key = WatchKey {
        source: "issues".into(),
        id: "1".into(),
    };
    known.spec.proposal.ignore = vec![key.clone()];
    known.spec.proposal.seeds = vec![WatchSeed { key, last: None }];
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(known),
        },
    );
    assert!(drawn(cx, "watch-setup-w1-known").is_some());
    assert!(drawn(cx, "watch-review-w1").is_none());
}

#[gpui::test]
fn cancel_discards_a_draft(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let draft = summary("w1", WatchState::Draft {});
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l)], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(detail(&draft, vec![])),
        },
    );
    click(cx, "watch-cancel-w1");
    assert_eq!(watch_actions(cx), ["stop w1"]);
}

#[gpui::test]
fn a_revision_listed_while_a_fetch_is_out_is_fetched_too(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let draft = summary("w1", WatchState::Draft {});
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l.clone())], 1);
    find::tests::frames(cx);
    let mut revised = draft.clone();
    revised.rev = WatchRev(2);
    l.watches = vec![revised.clone()];
    serve_live(cx, vec![(1, l)], 2);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 2);
    // Revision 1's reply, in last, isn't what Start confirms.
    let reply = |d: &chasm_protocol::WatchSummary| FetchBody::Watch {
        watch: Box::new(detail(d, vec![])),
    };
    answer(cx, asked[1].0, reply(&revised));
    answer(cx, asked[0].0, reply(&draft));
    click(cx, "watch-start-w1");
    assert_eq!(watch_actions(cx), ["confirm w1 2"]);
}

#[gpui::test]
fn a_draft_whose_sources_fail_to_load_can_still_be_cancelled(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let mut l = live(2, "");
    l.watches = vec![summary("w1", WatchState::Draft {})];
    serve_live(cx, vec![(1, l)], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        hub.answer(asked[0].0, Err(chasm_protocol::FetchError::NotFound {}), cx)
    });
    find::tests::frames(cx);
    assert!(drawn(cx, "watch-start-w1").is_none());
    click(cx, "watch-cancel-w1");
    assert_eq!(watch_actions(cx), ["stop w1"]);
}

#[gpui::test]
fn a_draft_without_a_model_asks_for_one_and_revises_with_it(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let mut draft = summary("w1", WatchState::Draft {});
    draft.model = None;
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l.clone())], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    let problem = "choose the model its checks run with".to_owned();
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(detail(&draft, vec![problem])),
        },
    );
    // The card offers a choice, and Start stays disabled meanwhile.
    assert!(drawn(cx, "watch-model-w1").is_some());
    click(cx, "watch-start-w1");
    assert_eq!(watch_actions(cx), Vec::<String>::new());
    // Nothing is picked until the user picks: the menu opens on Claude's
    // heading, then its models in order.
    click(cx, "watch-model-w1");
    assert!(drawn(cx, "menu-panel").is_some());
    click(cx, &claude_item("haiku"));
    assert_eq!(watch_actions(cx), ["revise w1 1 claude/haiku"]);
    assert!(drawn(cx, "menu-panel").is_none());
    ack_last(cx);
    // Its revision, once in, shows the model and can start.
    let mut revised = draft.clone();
    revised.rev = WatchRev(2);
    revised.model = Some(chasm_protocol::WatchModel {
        harness: chasm_model::Harness::Claude,
        model: "haiku".into(),
    });
    l.watches = vec![revised.clone()];
    serve_live(cx, vec![(1, l)], 2);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 2);
    answer(
        cx,
        asked[1].0,
        FetchBody::Watch {
            watch: Box::new(detail(&revised, vec![])),
        },
    );
    assert!(drawn(cx, "watch-model-w1").is_none());
    click(cx, "watch-start-w1");
    assert_eq!(
        watch_actions(cx),
        ["revise w1 1 claude/haiku", "confirm w1 2"]
    );
}

#[gpui::test]
fn a_draft_without_matches_starts_without_a_model(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let mut draft = summary("w1", WatchState::Draft {});
    draft.model = None;
    draft.trigger = chasm_protocol::WatchTrigger::Changed {};
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l)], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    let mut unjudged = detail(&draft, vec![]);
    unjudged.spec.proposal.matches.clear();
    unjudged.spec.proposal.brief.clear();
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(unjudged),
        },
    );
    // No model to choose: it starts as it is.
    assert!(drawn(cx, "watch-setup-w1-matches").is_some());
    assert!(drawn(cx, "watch-model-w1").is_none());
    click(cx, "watch-start-w1");
    assert_eq!(watch_actions(cx), ["confirm w1 1"]);
}

#[gpui::test]
fn a_model_with_a_problem_can_be_changed_but_not_started(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let draft = summary("w1", WatchState::Draft {});
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l)], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    let problem = "haiku isn't available on this profile".to_owned();
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(detail(&draft, vec![problem])),
        },
    );
    click(cx, "watch-start-w1");
    assert_eq!(watch_actions(cx), Vec::<String>::new());
    click(cx, "watch-model-w1");
    click(cx, &claude_item("sonnet"));
    assert_eq!(watch_actions(cx), ["revise w1 1 claude/sonnet"]);
}

#[gpui::test]
fn the_model_button_closes_its_open_menu(cx: &mut TestAppContext) {
    let (_, cx) = mounted(cx);
    let mut draft = summary("w1", WatchState::Draft {});
    draft.model = None;
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l)], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(detail(&draft, vec!["choose the model".into()])),
        },
    );
    click(cx, "watch-model-w1");
    assert!(drawn(cx, "menu-panel").is_some());
    click(cx, "watch-model-w1");
    assert!(drawn(cx, "menu-panel").is_none());
}

/// chasmd's reply to the latest action: rejected for `reason`.
fn reject_last(cx: &mut VisualTestContext, reason: chasm_protocol::Rejection) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let (action_id, _) = *hub.acted().last().expect("an action");
        let result = chasm_protocol::ActResult::Rejected { reason };
        hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx);
    });
    find::tests::frames(cx);
}

fn recheck(
    chat: &Entity<ChatView>,
    cx: &mut VisualTestContext,
    watch: &chasm_protocol::WatchSummary,
) -> crate::chat::watches::Recheck {
    chat.read_with(cx, |chat, cx| {
        let rechecking = (chat.actions.read(cx)).rechecking(chat.session, &watch.id);
        chat.watches.card_state(watch, rechecking).2
    })
}

fn notice(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| {
        let actions = chat.read(cx).actions.clone();
        actions.read(cx).notice(session(1)).map(str::to_owned)
    })
}

#[gpui::test]
fn check_again_confirms_the_revision_shown_and_follows_chasmd_s_answer(cx: &mut TestAppContext) {
    use crate::chat::watches::Recheck;
    let (chats, cx) = mounted(cx);
    let draft = summary("w1", WatchState::Draft {});
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l.clone())], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    // Without problems, there is nothing to check again.
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(detail(&draft, vec![])),
        },
    );
    assert!(drawn(cx, "watch-again-w1").is_none());
    // Revised with a problem, the card offers it.
    let mut blocked = draft.clone();
    blocked.rev = WatchRev(2);
    l.watches = vec![blocked.clone()];
    serve_live(cx, vec![(1, l.clone())], 2);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    answer(
        cx,
        asked[1].0,
        FetchBody::Watch {
            watch: Box::new(detail(&blocked, vec!["issues: feed not found".into()])),
        },
    );
    assert!(drawn(cx, "watch-again-w1").is_some());
    // It confirms the revision shown, once while chasmd answers.
    click(cx, "watch-again-w1");
    assert_eq!(watch_actions(cx), ["confirm w1 2"]);
    assert_eq!(recheck(&chats[0], cx, &blocked), Recheck::Pending);
    click(cx, "watch-again-w1");
    assert_eq!(watch_actions(cx), ["confirm w1 2"]);
    // Nothing changed and still blocked: the card says so, without a
    // notice of its own.
    reject_last(
        cx,
        chasm_protocol::Rejection::BadWatch {
            reason: "issues: feed not found".into(),
        },
    );
    assert_eq!(recheck(&chats[0], cx, &blocked), Recheck::StillBlocked);
    assert_eq!(notice(&chats[0], cx), None);
    // Changed: chasmd lists revision 3 and the card moves to it.
    click(cx, "watch-again-w1");
    assert_eq!(watch_actions(cx), ["confirm w1 2", "confirm w1 2"]);
    let mut changed = blocked.clone();
    changed.rev = WatchRev(3);
    l.watches = vec![changed.clone()];
    serve_live(cx, vec![(1, l)], 3);
    find::tests::frames(cx);
    reject_last(
        cx,
        chasm_protocol::Rejection::WatchChanged {
            rev: WatchRev(3),
            reason: "feed is now found".into(),
        },
    );
    assert_eq!(recheck(&chats[0], cx, &changed), Recheck::None);
    let asked = watch_fetches(cx);
    assert_eq!(asked.len(), 3);
    answer(
        cx,
        asked[2].0,
        FetchBody::Watch {
            watch: Box::new(detail(&changed, vec![])),
        },
    );
    assert!(drawn(cx, "watch-again-w1").is_none());
    click(cx, "watch-start-w1");
    assert_eq!(
        watch_actions(cx),
        ["confirm w1 2", "confirm w1 2", "confirm w1 3"]
    );
}

#[gpui::test]
fn check_again_reports_a_change_that_brings_no_new_revision(cx: &mut TestAppContext) {
    use crate::chat::watches::Recheck;
    let (chats, cx) = mounted(cx);
    let draft = summary("w1", WatchState::Draft {});
    let mut l = live(2, "");
    l.watches = vec![draft.clone()];
    serve_live(cx, vec![(1, l)], 1);
    find::tests::frames(cx);
    let asked = watch_fetches(cx);
    answer(
        cx,
        asked[0].0,
        FetchBody::Watch {
            watch: Box::new(detail(&draft, vec!["issues: feed not found".into()])),
        },
    );
    // Its chat moved to another profile: the same revision, rejected.
    click(cx, "watch-again-w1");
    reject_last(
        cx,
        chasm_protocol::Rejection::WatchChanged {
            rev: WatchRev(1),
            reason: "its chat's profile changed".into(),
        },
    );
    assert_eq!(recheck(&chats[0], cx, &draft), Recheck::None);
    assert_eq!(
        notice(&chats[0], cx).as_deref(),
        Some("The watch changed: its chat's profile changed.")
    );
    // Checked again, the notice goes and the card says what it found.
    click(cx, "watch-again-w1");
    assert_eq!(notice(&chats[0], cx), None);
    reject_last(
        cx,
        chasm_protocol::Rejection::BadWatch {
            reason: "issues: feed not found".into(),
        },
    );
    assert_eq!(recheck(&chats[0], cx, &draft), Recheck::StillBlocked);
    assert_eq!(notice(&chats[0], cx), None);
}
