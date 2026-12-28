use std::cell::RefCell;

use chasm_protocol::{Row, SessionId, UsageChat, UsageReading, UsageUse, UsageWeek};
use gpui::{Entity, TestAppContext, VisualTestContext};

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

fn page(cx: &mut TestAppContext) -> (Entity<UsagePage>, Sent, VisualTestContext) {
    cx.update(init);
    let sent: Sent = Rc::default();
    let log = sent.clone();
    let (view, window_cx) = cx.add_window_view(|window, cx| {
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
    (view, sent, window_cx)
}

fn answer(view: &Entity<UsagePage>, sent: &Sent, report: UsageReport, cx: &mut VisualTestContext) {
    let req = sent.borrow().last().unwrap().0;
    let body = Ok(FetchBody::Usage {
        report: Box::new(report),
    });
    view.update(cx, |view, cx| view.fetched(&Fetched { req, body }, cx));
    cx.run_until_parked_with_frame();
}

fn asked(sent: &Sent) -> (Option<Harness>, UsageRange) {
    match &sent.borrow().last().unwrap().1 {
        FetchReq::Usage { query } => (query.harness, query.range),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn the_keys_choose_a_tab_and_open_a_chat(cx: &mut TestAppContext) {
    let (view, sent, mut cx) = page(cx);
    let cx = &mut cx;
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
    let (view, sent, mut cx) = page(cx);
    let cx = &mut cx;
    let reading = UsageReport {
        reading: Some(UsageReading { done: 1, total: 9 }),
        ..report(vec![chat(0, None)], vec![used(0, 0, 0, 5)])
    };
    answer(&view, &sent, reading, cx);
    cx.advance_clock(READING);
    cx.run_until_parked_with_frame();
    assert_eq!(sent.borrow().len(), 2);
    answer(
        &view,
        &sent,
        report(vec![chat(0, None)], vec![used(0, 0, 0, 6)]),
        cx,
    );
    cx.advance_clock(READING);
    cx.run_until_parked_with_frame();
    assert_eq!(sent.borrow().len(), 2);
    cx.advance_clock(REFRESH);
    cx.run_until_parked_with_frame();
    assert_eq!(sent.borrow().len(), 3);
}
