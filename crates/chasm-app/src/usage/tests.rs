use std::cell::RefCell;

use chasm_protocol::{Row, SessionId, UsageChat, UsageReading, UsageUse, UsageWeek};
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
        session: Some(id(n)),
        title: format!("chat {n}"),
        cwd: format!("/w/p{n}"),
        lead,
        last_ms: i64::from(n),
        ..UsageChat::new(Harness::Claude)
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
fn chats_that_aren_t_listed_come_last_and_count() {
    let others = |n: u32, lead| UsageChat {
        together: Some(n),
        lead,
        cwd: "/w/p0".into(),
        ..UsageChat::new(Harness::Claude)
    };
    let chats = vec![
        chat(0, None),
        chat(1, Some(0)),
        others(4, Some(0)),
        others(30, None),
        UsageChat {
            cwd: "/w/p1".into(),
            ..others(1, None)
        },
    ];
    let uses = vec![
        used(0, 0, 0, 1),
        used(1, 0, 0, 2),
        used(2, 0, 0, 50),
        used(3, 0, 0, 100),
        used(3, 1, 1, 100),
        used(4, 1, 1, 3),
    ];
    let report = report(chats, uses);
    let led = worked_out(&report, Split::Project, true);
    assert_eq!(titles(&led), ["chat 0", "30 other chats", "1 other chat"]);
    let workers: Vec<_> = (led.chats[0].workers.iter())
        .map(|w| w.title.as_str())
        .collect();
    assert_eq!(workers, ["chat 1", "4 other workers"]);
    assert_eq!(led.chats[0].worker_count(), 5);
    assert_eq!(led.total.new_tokens(), 2 * 256);
    let chats = |f: &Figures| -> Vec<(String, usize, bool)> {
        (f.series.iter())
            .map(|s| (s.name.clone(), s.chats, s.at_most))
            .collect()
    };
    assert_eq!(
        chats(&led),
        [("p0".into(), 35, false), ("p1".into(), 2, false)]
    );
    // Which of the 30 used which model isn't known.
    let alone = worked_out(&report, Split::Model, false);
    assert_eq!(
        titles(&alone),
        [
            "chat 1",
            "chat 0",
            "30 other chats",
            "4 other chats",
            "1 other chat"
        ]
    );
    assert_eq!(
        chats(&alone),
        [
            ("Opus 5.5".into(), 36, true),
            ("Sonnet 5.5".into(), 31, true)
        ]
    );
    let mut keys: Vec<_> = alone.chats.iter().map(|c| &c.chat.key).collect();
    keys.dedup();
    assert_eq!(keys.len(), 5);
}

/// chasmd adds chats up by folder, and several can be of one project.
#[test]
fn others_of_one_project_are_one_line() {
    let others = |n: u32, cwd: &str, lead, last_ms| UsageChat {
        together: Some(n),
        lead,
        cwd: cwd.into(),
        last_ms,
        ..UsageChat::new(Harness::Claude)
    };
    let (root, trees) = ("/w/tern", "/w/tern__worktrees");
    let chats = vec![
        chat(0, None),
        others(2, root, Some(0), 3),
        others(3, trees, Some(0), 4),
        others(1, root, None, 5),
        others(1, trees, None, 9),
        UsageChat {
            harness: Harness::Codex,
            ..others(1, trees, None, 6)
        },
        others(1, "/z/tern", None, 7),
        // Leads that used nothing themselves.
        others(4, "/w/tern/crates", None, 10),
    ];
    let part = |used: UsageUse, cost_usd, points| UsageUse {
        cost_usd,
        limit: Some(points),
        ..used
    };
    let uses = vec![
        used(0, 0, 0, 1),
        used(1, 0, 0, 10),
        used(2, 0, 1, 20),
        part(used(3, 0, 0, 100), Some(2.), 1.),
        part(used(4, 0, 0, 200), None, 2.),
        part(used(4, 1, 1, 300), Some(3.), 4.),
        used(5, 0, 0, 40),
        used(6, 0, 0, 30),
    ];
    let mut report = report(chats, uses);
    report.limit = Some(UsageWeek {
        used_pct: 9,
        resets_at_ms: 604_800_000,
    });
    let all = worked_out(&report, Split::Project, true);
    let lines: Vec<_> = (all.chats.iter())
        .map(|c| (c.chat.title.as_str(), c.chat.harness, c.sum.new_tokens()))
        .collect();
    assert_eq!(
        lines,
        [
            ("chat 0", Harness::Claude, 62),
            ("2 other chats", Harness::Claude, 1200),
            ("1 other chat", Harness::Codex, 80),
            ("1 other chat", Harness::Claude, 60),
        ]
    );
    let workers: Vec<_> = (all.chats[0].workers.iter())
        .map(|w| (w.title.as_str(), w.count, w.sum.new_tokens(), w.last_ms))
        .collect();
    assert_eq!(workers, [("5 other workers", 5, 60, 4)]);
    let both = &all.chats[1];
    assert_eq!((both.chat.count, both.last_ms), (2, 9));
    assert_eq!((both.sum.cost, both.sum.partial()), (Some(5.), true));
    assert_eq!((both.sum.cached, both.sum.limit), (6000, Some(7.)));
    assert_eq!(both.chat.models, ["Opus 5.5", "Sonnet 5.5"]);
    // The table counts the same chats.
    assert_eq!(all.series.iter().map(|s| s.chats).sum::<usize>(), 10);
    assert_eq!(all.total.new_tokens(), 2 * 701);
    // By themselves, those of a lead stay apart from the rest.
    let alone = worked_out(&report, Split::Project, false);
    let counts: Vec<_> = alone.chats.iter().map(|c| c.chat.count).collect();
    assert_eq!(counts, [1, 2, 1, 1, 5]);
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
fn a_project_whose_folder_is_gone_is_one() {
    let mut notes = project("p2", "notes", "/w/notes");
    let Row::Project(row) = &mut notes else {
        unreachable!()
    };
    row.kind = chasm_protocol::ProjectKind::Folder;
    let model = SidebarModel::build_placed(&[project("p1", "tern", "/w/tern"), notes]);
    let cwds = [
        "/w/tern",
        "/w/tern/docs",
        "/w/tern__worktrees/gone",
        "/w/ternary",
        "/w/notes",
        "/w/notes/trip",
    ];
    let chats = (cwds.iter().enumerate())
        .map(|(n, cwd)| UsageChat {
            cwd: (*cwd).into(),
            ..chat(n as u8, None)
        })
        .collect();
    let uses = (0..cwds.len() as u32).map(|n| used(n, 0, 0, 1)).collect();
    let report = report(chats, uses);
    let all = figures(&report, &model, Split::Project, true, |t| t.to_owned());
    let mut names: Vec<_> = (all.series.iter())
        .map(|s| (s.name.as_str(), s.chats))
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [("notes", 1), ("tern", 3), ("ternary", 1), ("trip", 1)]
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
fn only_what_can_be_opened_is_a_link(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    let gone = UsageChat {
        gone: true,
        ..chat(1, None)
    };
    let deleted = UsageChat {
        title: String::new(),
        deleted: true,
        ..gone.clone()
    };
    let deleted = UsageChat {
        session: Some(id(0)),
        ..deleted
    };
    let others = UsageChat {
        together: Some(9),
        ..UsageChat::new(Harness::Claude)
    };
    let chats = vec![deleted, gone, chat(2, None), others];
    let uses = (0..4).map(|n| used(n, 0, 0, 9 - u64::from(n))).collect();
    answer(&view, &sent, report(chats, uses), cx);
    view.read_with(cx, |view, _| {
        assert_eq!(
            titles(&view.drawn.as_ref().unwrap().figures),
            ["Deleted chat", "chat 1", "chat 2", "9 other chats"]
        );
    });
    let opened: Rc<RefCell<Vec<ChatKey>>> = Rc::default();
    let log = opened.clone();
    let _events = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &UsageEvent, _| {
            if let UsageEvent::Open(chat) = event {
                log.borrow_mut().push(chat.clone());
            }
        })
    });
    cx.simulate_keystrokes("down enter down enter down enter down enter");
    assert_eq!(*opened.borrow(), [ChatKey::Chasm(id(2))]);
}

#[gpui::test]
fn longer_ranges_are_asked_for_by_week_and_month(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    let first = report(vec![chat(0, None)], vec![used(0, 0, 0, 5)]);
    answer(&view, &sent, first, cx);
    let query = |sent: &Sent| match &sent.borrow().last().unwrap().1 {
        FetchReq::Usage { query } => query.clone(),
        other => panic!("{other:?}"),
    };
    assert!(query(&sent).bars.is_empty());
    for (range, wanted, bars) in [
        (Range::NinetyDays, UsageRange::Days { days: 90 }, 14),
        (Range::All, UsageRange::All {}, 120),
    ] {
        view.update(cx, |view, cx| view.pick_range(range, cx));
        let query = query(&sent);
        assert_eq!((query.range, query.midnights.len()), (wanted, 90));
        assert_eq!(query.bars.len(), bars);
        assert!(query.bars.is_sorted());
        assert!(range != Range::NinetyDays || query.bars[0] <= query.midnights[0]);
        // What showed stays until the answer comes.
        view.read_with(cx, |view, _| {
            assert_eq!(view.shown().unwrap().range, Range::Week);
        });
    }
    // Every tab has it, so it stays.
    cx.simulate_keystrokes("right");
    assert_eq!(asked(&sent), (None, UsageRange::All {}));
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

#[gpui::test]
fn the_names_under_the_chart_stay_inside_it(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    const DAY: i64 = 86_400_000;
    // The last bar of so many months has no name, but the one before it does.
    let february = chrono::NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
    let months = (0..40)
        .rev()
        .filter_map(|ago| midnight(february.checked_sub_months(chrono::Months::new(ago))?));
    for (range, days) in [
        (Range::Week, (0..7).map(|n| n * DAY).collect::<Vec<_>>()),
        (Range::ThirtyDays, (0..30).map(|n| n * DAY).collect()),
        (Range::NinetyDays, (0..14).map(|n| 7 * n * DAY).collect()),
        (Range::All, months.collect()),
    ] {
        view.update(cx, |view, cx| view.pick_range(range, cx));
        let bars = days.len();
        let report = UsageReport {
            days,
            ..report(vec![chat(0, None)], vec![used(0, 0, 0, 5)])
        };
        answer(&view, &sent, report, cx);
        for width in [400., 764., 900., 1100.] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(900.)));
            cx.run_until_parked();
            let chart = cx.debug_bounds("usage-chart").unwrap();
            for n in 0..bars {
                let name: &'static str = Box::leak(format!("usage-bar-name-{n}").into_boxed_str());
                if let Some(name) = cx.debug_bounds(name) {
                    assert!(name.right() <= chart.right(), "{range:?} {width} {n}");
                }
            }
        }
    }
}

#[gpui::test]
fn a_name_that_fits_stays_under_its_bar(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    let report = UsageReport {
        days: (0..8).map(|n| n * 86_400_000).collect(),
        ..report(vec![chat(0, None)], vec![used(0, 0, 0, 5)])
    };
    answer(&view, &sent, report, cx);
    cx.simulate_resize(gpui::size(gpui::px(400.), gpui::px(900.)));
    cx.run_until_parked();
    let mut middle = |name| cx.debug_bounds(name).unwrap().center().x;
    let [a, b, c] = ["usage-bar-name-5", "usage-bar-name-6", "usage-bar-name-7"].map(&mut middle);
    assert!((c - b - (b - a)).abs() < gpui::px(1.), "{a} {b} {c}");
}

/// Which it is can change while the page shows it, as with another profile.
#[gpui::test]
fn the_last_limit_week_gives_way_once_there_is_none(cx: &mut TestAppContext) {
    let (view, sent, cx) = page(cx);
    view.update(cx, |view, cx| view.pick_range(Range::LastWeek, cx));
    let with = UsageReport {
        last_week: true,
        ..report(vec![chat(0, None)], vec![used(0, 0, 0, 5)])
    };
    answer(&view, &sent, with.clone(), cx);
    view.read_with(cx, |view, _| assert_eq!(view.range, Range::LastWeek));
    let without = UsageReport {
        last_week: false,
        ..with
    };
    view.update(cx, |view, cx| view.ask(cx));
    answer(&view, &sent, without, cx);
    let week = (Some(Harness::Claude), UsageRange::LimitWeek {});
    assert_eq!(asked(&sent), week);
}
