use std::cell::RefCell;

use chasm_protocol::{SessionId, UsageChat, UsageReading, UsageUse, UsageWeek};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::figures::scale;
use super::*;
use crate::sidebar::model::tests::{project, worktree};

type Sent = Rc<RefCell<Vec<(FetchId, FetchReq)>>>;

fn id(n: u8) -> SessionId {
    format!("01K0A7Z8B4C5D6E7F8G9HJKM{n:02}").parse().unwrap()
}

fn chat(n: u8, lead: Option<u32>) -> UsageChat {
    UsageChat {
        harness: Harness::Claude,
        session: Some(id(n)),
        native_id: None,
        title: format!("chat {n}"),
        cwd: format!("/w/p{n}"),
        lead,
        last_ms: i64::from(n),
        whole: None,
    }
}

fn used(chat: u32, model: u32, day: u32, tokens: u64) -> UsageUse {
    UsageUse {
        chat,
        model,
        day,
        input: tokens,
        cached: 10 * tokens,
        output: tokens,
        cost_usd: Some(1.),
        ..UsageUse::default()
    }
}

fn report(chats: Vec<UsageChat>, uses: Vec<UsageUse>) -> UsageReport {
    UsageReport {
        from_ms: 0,
        to_ms: 172_800_000,
        days: vec![0, 86_400_000],
        models: vec!["claude-opus-5-5".into(), "claude-sonnet-5-5".into()],
        chats,
        uses,
        ..UsageReport::default()
    }
}

fn worked_out(report: &UsageReport, split: Split, workers: bool) -> Figures {
    let rows = [
        project("p1", "tern", "/w/tern"),
        worktree("p1", "/w/tern", Some("main"), true),
    ];
    let model = SidebarModel::build_placed(&rows);
    figures(report, &model, split, workers, |t| t.to_owned())
}

fn titles(figures: &Figures) -> Vec<&str> {
    figures
        .chats
        .iter()
        .map(|c| c.chat.title.as_str())
        .collect()
}

#[test]
fn a_lead_counts_its_workers_and_theirs() {
    let chats = vec![
        chat(0, None),
        chat(1, Some(0)),
        chat(2, Some(1)),
        chat(3, None),
    ];
    let uses = vec![
        used(0, 0, 0, 1),
        used(1, 0, 0, 5),
        used(2, 0, 1, 7),
        used(3, 0, 0, 9),
    ];
    let report = report(chats, uses);
    let led = worked_out(&report, Split::Project, true);
    assert_eq!(titles(&led), ["chat 0", "chat 3"]);
    let lead = &led.chats[0];
    assert_eq!((lead.sum.new_tokens(), lead.chat.sum.new_tokens()), (26, 2));
    assert_eq!(lead.last_ms, 2);
    let workers: Vec<_> = lead.workers.iter().map(|w| w.title.as_str()).collect();
    assert_eq!(workers, ["chat 2", "chat 1"]);
    let alone = worked_out(&report, Split::Project, false);
    assert_eq!(titles(&alone), ["chat 3", "chat 2", "chat 1", "chat 0"]);
    assert_eq!(led.total, alone.total);
}

#[test]
fn a_lead_that_used_nothing_shows_with_its_workers_only() {
    let report = report(
        vec![chat(0, None), chat(1, Some(0))],
        vec![used(1, 0, 0, 5)],
    );
    assert_eq!(titles(&worked_out(&report, Split::Model, true)), ["chat 0"]);
    assert_eq!(
        titles(&worked_out(&report, Split::Model, false)),
        ["chat 1"]
    );
}

#[test]
fn the_limit_ranks_where_it_is_split() {
    let part = |used: UsageUse, points: f64| UsageUse {
        limit: Some(points),
        ..used
    };
    let mut report = report(
        vec![chat(0, None), chat(1, None)],
        vec![part(used(0, 0, 0, 9), 1.), part(used(1, 1, 0, 5), 3.)],
    );
    report.limit = Some(UsageWeek {
        used_pct: 4,
        resets_at_ms: 604_800_000,
    });
    let by_model = worked_out(&report, Split::Model, true);
    assert!(by_model.split_limit);
    assert_eq!(titles(&by_model), ["chat 1", "chat 0"]);
    let names: Vec<_> = by_model.series.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Sonnet 5.5", "Opus 5.5"]);
    assert_eq!(by_model.total.limit, Some(4.));
}

#[test]
fn a_cost_known_in_part_says_so() {
    let unpriced = UsageUse {
        cost_usd: None,
        ..used(0, 0, 1, 5)
    };
    let sum = |uses| worked_out(&report(vec![chat(0, None)], uses), Split::Model, true).total;
    let part = sum(vec![used(0, 0, 0, 5), unpriced]);
    assert_eq!((part.cost, part.partial()), (Some(1.), true));
    let none = sum(vec![unpriced]);
    assert_eq!((none.cost, none.partial()), (None, false));
}

#[test]
fn series_past_the_first_few_fold_into_one() {
    let chats: Vec<_> = (0..8).map(|n| chat(n, None)).collect();
    let uses = (0..8).map(|n| used(n, 0, 0, 100 - u64::from(n))).collect();
    let all = worked_out(&report(chats, uses), Split::Project, true);
    let names: Vec<_> = all.series.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["p0", "p1", "p2", "p3", "p4", "3 more"]);
    let rest = &all.series[5];
    assert_eq!((rest.chats, rest.sum.new_tokens()), (3, 2 * (95 + 94 + 93)));
    assert_eq!(rest.days[0], rest.sum);
}

#[test]
fn a_chat_belongs_to_the_project_it_ran_in() {
    let at = |n, cwd: &str| UsageChat {
        cwd: cwd.into(),
        ..chat(n, None)
    };
    let chats = vec![
        at(0, "/w/tern/crates"),
        at(1, "/w/tern__worktrees/gone"),
        at(2, "/tmp/try/"),
        at(3, ""),
    ];
    let uses = (0..4).map(|n| used(n, 0, 0, 1)).collect();
    let all = worked_out(&report(chats, uses), Split::Project, true);
    let mut places: Vec<_> = (all.series.iter())
        .map(|s| (s.name.as_str(), s.chats))
        .collect();
    places.sort_unstable();
    assert_eq!(places, [("Not known", 1), ("tern", 2), ("try", 1)]);
}

#[test]
fn projects_of_one_name_stay_apart() {
    let at = |n, cwd: &str| UsageChat {
        cwd: cwd.into(),
        ..chat(n, None)
    };
    let named = |cwds: &[&str]| -> Vec<(String, usize)> {
        let chats = (cwds.iter().enumerate())
            .map(|(n, cwd)| at(n as u8, cwd))
            .collect();
        let uses = (0..cwds.len() as u32).map(|n| used(n, 0, 0, 1)).collect();
        let all = worked_out(&report(chats, uses), Split::Project, true);
        // The chats say the same as the table.
        for chat in &all.chats {
            assert!(all.series.iter().any(|s| s.name == chat.chat.project));
        }
        let mut names: Vec<_> = (all.series.iter())
            .map(|s| (s.name.clone(), s.chats))
            .collect();
        names.sort_unstable();
        names
    };
    let is = |cwds: &[&str], names: &[(&str, usize)]| {
        let names: Vec<_> = names.iter().map(|(n, c)| ((*n).to_owned(), *c)).collect();
        assert_eq!(named(cwds), names);
    };
    is(
        &["/a/site", "/b/site", "/b/site__worktrees/fix", "/b/other"],
        &[("a/site", 1), ("b/site", 2), ("other", 1)],
    );
    is(
        &["/a/x/site", "/b/x/site"],
        &[("a/x/site", 1), ("b/x/site", 1)],
    );
    // One listed in the sidebar, and one that isn't.
    is(
        &[
            "/w/tern",
            "/w/tern__worktrees/gone",
            "/z/tern__worktrees/gone",
        ],
        &[("w/tern", 2), ("z/tern", 1)],
    );
    is(&["/a/site", "/a/site/"], &[("site", 2)]);
}

#[test]
fn a_listed_project_keeps_its_name_and_removed_worktrees() {
    let mut renamed = project("p1", "site", "/code/monorepo");
    let Row::Project(row) = &mut renamed else {
        unreachable!()
    };
    row.former.push(chasm_protocol::FormerCheckout {
        path: "/trees/monorepo__worktrees/old".into(),
        branch: None,
        sessions: Vec::new(),
        removed: true,
        available: false,
        can_recreate: false,
        snapshot: None,
    });
    let model = SidebarModel::build_placed(&[
        renamed,
        worktree("p1", "/code/monorepo", Some("main"), true),
    ]);
    let names = |cwds: &[&str]| -> Vec<String> {
        let chats = (cwds.iter().enumerate())
            .map(|(n, cwd)| UsageChat {
                cwd: (*cwd).into(),
                ..chat(n as u8, None)
            })
            .collect();
        let uses = (0..cwds.len() as u32).map(|n| used(n, 0, 0, 1)).collect();
        let report = report(chats, uses);
        let all = figures(&report, &model, Split::Project, true, |t| t.to_owned());
        let mut names: Vec<_> = all.series.into_iter().map(|s| s.name).collect();
        names.sort_unstable();
        names
    };
    assert_eq!(
        [
            names(&["/code/monorepo", "/code/site"]),
            // Its worktrees are kept elsewhere, and none is left.
            names(&["/code/monorepo", "/trees/monorepo__worktrees/gone"]),
            names(&["/a/__worktrees/fix"]),
        ],
        [
            vec!["code/site", "site (code/monorepo)"],
            vec!["site"],
            vec!["fix"],
        ]
    );
}

#[test]
fn the_chart_s_lines_are_round_and_few() {
    for max in [
        0,
        3,
        999,
        1_000,
        26_000_000,
        49_700_000,
        u64::from(u32::MAX),
    ] {
        let (step, lines) = scale(max);
        assert!(
            (1..=4).contains(&lines) && step * lines >= max,
            "{max}: {step} x {lines}"
        );
        assert!(max < 8 || lines >= 2, "{max}: {step} x {lines}");
    }
    assert_eq!(scale(49_700_000), (20_000_000, 3));
}

#[test]
fn a_colour_stays_with_what_it_was_given_to() {
    let of =
        |names: &[&str]| -> Vec<Of> { names.iter().map(|n| Of::Project((*n).into())).collect() };
    let mut slots = Slots::default();
    slots.assign(of(&["a", "b", "c"]).iter());
    let b = slots.0[&Of::Project("b".into())];
    slots.assign(of(&["d", "b", "e", "f", "g"]).iter());
    slots.assign(of(&["h", "b", "i", "a", "j"]).iter());
    assert_eq!(slots.0[&Of::Project("b".into())], b);
    let mut shown: Vec<_> = ["h", "b", "i", "a", "j"]
        .map(|n| slots.0[&Of::Project(n.into())])
        .into();
    shown.sort_unstable();
    shown.dedup();
    assert_eq!(shown.len(), 5);
}

fn page(cx: &mut TestAppContext) -> (Entity<UsagePage>, Sent, &mut VisualTestContext) {
    cx.update(init);
    let sent: Sent = Rc::default();
    let log = sent.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let fetch: FetchFn = Box::new(move |what, _| {
            let mut log = log.borrow_mut();
            let id = FetchId(log.len() as u32 + 1);
            log.push((id, what));
            id
        });
        let page = UsagePage::with_fetch(
            fetch,
            Rc::default(),
            Vec::new(),
            None,
            Some(Harness::Claude),
            cx,
        );
        window.focus(&page.focus, cx);
        page
    });
    (view, sent, cx)
}

fn answer(view: &Entity<UsagePage>, sent: &Sent, report: UsageReport, cx: &mut VisualTestContext) {
    let req = sent.borrow().last().unwrap().0;
    let body = Ok(FetchBody::Usage {
        report: Box::new(report),
    });
    view.update(cx, |view, cx| view.fetched(&Fetched { req, body }, cx));
    cx.run_until_parked();
}

fn asked(sent: &Sent) -> (Option<Harness>, UsageRange) {
    match &sent.borrow().last().unwrap().1 {
        FetchReq::Usage { query } => (query.harness, query.range),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn the_keys_choose_a_tab_and_open_a_chat(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    assert_eq!(
        asked(&sent),
        (Some(Harness::Claude), UsageRange::LimitWeek {})
    );
    let chats = vec![chat(0, None), chat(1, Some(0)), chat(2, None)];
    let uses = vec![used(0, 0, 0, 9), used(1, 0, 0, 5), used(2, 0, 0, 1)];
    answer(&view, &sent, report(chats, uses), cx);
    let opened: Rc<RefCell<Vec<Option<ChatKey>>>> = Rc::default();
    let log = opened.clone();
    let _events = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &UsageEvent, _| {
            log.borrow_mut().push(match event {
                UsageEvent::Open(chat) => Some(chat.clone()),
                UsageEvent::Close => None,
            })
        })
    });
    cx.simulate_keystrokes("down space down down enter down enter");
    assert_eq!(
        *opened.borrow(),
        [Some(ChatKey::Chasm(id(1))), Some(ChatKey::Chasm(id(2)))]
    );
    cx.simulate_keystrokes("right");
    // Everyone's: no other agent can run here. What showed stays until the
    // answer comes.
    assert_eq!(asked(&sent), (None, UsageRange::Days { days: 7 }));
    view.read_with(cx, |view, _| {
        assert_eq!(view.shown().unwrap().tab, Some(Harness::Claude));
    });
    answer(&view, &sent, report(Vec::new(), Vec::new()), cx);
    view.read_with(cx, |view, _| assert_eq!(view.shown().unwrap().tab, None));
    // Back, the last report shows while a newer one is asked for.
    cx.simulate_keystrokes("left");
    view.read_with(cx, |view, _| {
        assert_eq!(view.shown().unwrap().tab, Some(Harness::Claude));
        assert!(view.req.is_some());
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(opened.borrow().last(), Some(&None));
}

#[gpui::test]
fn it_asks_again_sooner_while_older_sessions_are_read(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    let reading = UsageReport {
        reading: Some(UsageReading { done: 1, total: 9 }),
        ..report(vec![chat(0, None)], vec![used(0, 0, 0, 5)])
    };
    answer(&view, &sent, reading, cx);
    cx.executor().advance_clock(READING);
    cx.run_until_parked();
    assert_eq!(sent.borrow().len(), 2);
    answer(
        &view,
        &sent,
        report(vec![chat(0, None)], vec![used(0, 0, 0, 6)]),
        cx,
    );
    cx.executor().advance_clock(READING);
    cx.run_until_parked();
    assert_eq!(sent.borrow().len(), 2);
    cx.executor().advance_clock(REFRESH);
    cx.run_until_parked();
    assert_eq!(sent.borrow().len(), 3);
}

#[gpui::test]
fn it_draws_at_every_width(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    let chats: Vec<_> = (0..20).map(|n| chat(n, (n > 14).then_some(0))).collect();
    let uses = (0..20)
        .map(|n| used(n, n % 2, n % 2, 1 + u64::from(n)))
        .collect();
    answer(&view, &sent, report(chats, uses), cx);
    for width in [400., 700., 1100.] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(900.)));
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.width.get(), width));
    }
    view.read_with(cx, |view, _| {
        assert_eq!(view.lines().len(), CHATS + 1);
        assert_eq!(view.lines().last(), Some(&Line::MoreChats));
    });
}
