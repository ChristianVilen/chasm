use super::*;
use crate::geometry::Rotation;
use crate::testing::{node, tree};
use crate::tree::{Kind, UnseenReason};

const MS: Duration = Duration::from_millis(1);

/// A scripted app: `react` changes the screen for each event, and `later`
/// holds screens that appear at a time.
struct Script {
    screen: UiTree,
    later: Vec<(Duration, UiTree)>,
    react: fn(&InputEvent, Duration, &mut Script),
    sent: Vec<InputEvent>,
    now: Duration,
    layout: KeyLayout,
    interrupt_at: Option<Duration>,
    failing_until: Duration,
    refuses_input: bool,
    /// The event that it fails to take, by how many came before.
    fails_at: Option<usize>,
    /// Until when a sheet slides in.
    moving_until: Duration,
    /// From when to when the device turns.
    turning: Option<(Duration, Duration)>,
    /// Where it was told that an action goes.
    aimed: Vec<Aim>,
    /// Whether each action has the device start another program.
    starts_program: bool,
}

impl Script {
    fn new(screen: UiTree, react: fn(&InputEvent, Duration, &mut Script)) -> Self {
        Self {
            screen,
            later: Vec::new(),
            react,
            sent: Vec::new(),
            now: Duration::ZERO,
            layout: KeyLayout::Us,
            interrupt_at: None,
            failing_until: Duration::ZERO,
            refuses_input: false,
            fails_at: None,
            moving_until: Duration::ZERO,
            turning: None,
            aimed: Vec::new(),
            starts_program: false,
        }
    }

    fn act(&mut self, action: Action) -> Result<Outcome, ActError<&'static str>> {
        self.act_until(action, None)
    }

    fn act_until(
        &mut self,
        action: Action,
        until: Option<Until>,
    ) -> Result<Outcome, ActError<&'static str>> {
        act(self, &action, until, SettlePolicy::default())
    }
}

impl Device for Script {
    type Error = &'static str;

    fn has_new_program(&mut self) -> bool {
        self.starts_program
    }

    fn read_tree(&mut self) -> Result<UiTree, &'static str> {
        self.now += 10 * MS;
        if self.now < self.failing_until {
            return Err("not ready");
        }
        while let Some(i) = self.later.iter().position(|(at, _)| *at <= self.now) {
            self.screen = self.later.remove(i).1;
        }
        Ok(self.screen.clone())
    }

    fn is_at_rest(&mut self) -> bool {
        self.now >= self.moving_until
    }

    fn is_turning(&mut self) -> bool {
        (self.turning).is_some_and(|(from, to)| (from..to).contains(&self.now))
    }

    fn send(&mut self, event: &InputEvent) -> Result<(), &'static str> {
        if self.refuses_input {
            return Err("no input");
        }
        // A lift that fails is the device's to make good.
        if self.fails_at == Some(self.sent.len()) && *event != InputEvent::TouchUp {
            self.fails_at = None;
            return Err("no input");
        }
        self.sent.push(event.clone());
        (self.react)(event, self.now, self);
        Ok(())
    }

    fn key_layout(&mut self) -> Result<KeyLayout, &'static str> {
        Ok(self.layout)
    }

    fn now(&self) -> Duration {
        self.now
    }

    fn wait(&mut self, time: Duration) -> bool {
        self.now += time;
        self.interrupt_at.is_none_or(|at| self.now < at)
    }

    fn aim(&mut self, aim: &Aim) {
        self.aimed.push(aim.clone());
    }
}

fn labelled(label: &str) -> Target {
    Target::Query(Query {
        label: Some(label.into()),
        ..Query::default()
    })
}

fn tapped_at(events: &[InputEvent]) -> Point {
    match events[0] {
        InputEvent::TouchDown {
            contacts: input::Contacts::One(p),
            ..
        } => p,
        ref other => panic!("not a touch: {other:?}"),
    }
}

fn nothing(_: &InputEvent, _: Duration, _: &mut Script) {}

#[test]
fn a_tap_lands_on_its_target_and_reports_what_changed() {
    let go = node(1, Kind::Button, "Go");
    let mut app = Script::new(
        tree([go.clone(), node(2, Kind::Text, "Ready")]),
        |event, _, app| {
            if *event == InputEvent::TouchUp {
                app.screen.nodes[1].label = Some("Done".into());
            }
        },
    );
    let outcome = app.act(Action::Tap(Target::Element(go.element))).unwrap();
    assert_eq!(tapped_at(&app.sent), go.frame.unwrap().center());
    assert_eq!(outcome.stop, StopReason::Settled);
    assert_eq!(outcome.diff.changed[0].after.name(), "Done");
    assert!(!outcome.unanswered);
    assert_eq!(outcome.target.unwrap().name(), "Go");
    assert_eq!(app.sent.len(), 2);
}

#[test]
fn a_reused_view_is_stale_and_never_touched() {
    let old = node(1, Kind::Cell, "Row 1").element;
    let mut app = Script::new(tree([node(1, Kind::Cell, "Row 20")]), nothing);
    match app.act(Action::Tap(Target::Element(old))) {
        Err(ActError::Stale { now: Some(now) }) => assert_eq!(now.name(), "Row 20"),
        other => panic!("{other:?}"),
    }
    let gone = node(9, Kind::Cell, "x").element;
    let result = app.act(Action::Tap(Target::Element(gone)));
    assert!(matches!(result, Err(ActError::Stale { now: None })));
    assert!(app.sent.is_empty());
}

#[test]
fn a_target_that_cannot_be_touched_is_refused() {
    let mut below = node(1, Kind::Button, "Below");
    below.visible = None;
    let twins = [node(2, Kind::Button, "Twin"), node(3, Kind::Button, "Twin")];
    let mut app = Script::new(tree([below].into_iter().chain(twins)), nothing);
    let mut tap = |target| app.act(Action::Tap(target)).unwrap_err();
    assert!(matches!(tap(labelled("Below")), ActError::OffScreen(_)));
    assert!(matches!(tap(labelled("Twin")), ActError::Ambiguous(all) if all.len() == 2));
    assert!(matches!(tap(labelled("Nope")), ActError::NotFound { .. }));
    let outside = Target::Point(Point::new(-1.0, 5.0));
    assert!(matches!(tap(outside), ActError::PointOffScreen(_)));
    assert!(app.sent.is_empty());
}

#[test]
fn a_visible_match_is_meant_over_one_scrolled_away() {
    let mut away = node(1, Kind::Button, "Same");
    away.visible = None;
    let here = node(2, Kind::Button, "Same");
    let mut app = Script::new(tree([away, here.clone()]), nothing);
    let outcome = app.act(Action::Tap(labelled("Same"))).unwrap();
    assert_eq!(outcome.target.unwrap().element, here.element);
}

#[test]
fn a_switch_named_as_its_row_is_tapped_on_its_knob() {
    let mut row = node(1, Kind::Switch, "Wi-Fi");
    row.visible = Some(Rect::new(20.0, 100.0, 360.0, 50.0));
    let mut knob = node(2, Kind::Switch, "");
    knob.label = None;
    knob.parent = Some(0);
    knob.visible = Some(Rect::new(310.0, 110.0, 60.0, 30.0));
    let mut app = Script::new(tree([row, knob]), nothing);
    let done = act(
        &mut app,
        &Action::Tap(labelled("Wi-Fi")),
        None,
        SettlePolicy::default(),
    )
    .unwrap();
    assert_eq!(tapped_at(&app.sent), Point::new(340.0, 125.0));
    assert_eq!(done.target.unwrap().name(), "Wi-Fi");
}

#[test]
fn the_keyboard_and_alerts_cover_what_is_under_them() {
    let place = |n: &mut Node, y, height| {
        n.frame = Some(Rect::new(0.0, y, 400.0, height));
        n.visible = n.frame;
    };
    let mut keyboard = node(1, Kind::Keyboard, "Keyboard");
    place(&mut keyboard, 500.0, 300.0);
    let mut key = node(2, Kind::Key, "q");
    place(&mut key, 510.0, 40.0);
    key.parent = Some(0);
    let mut under = node(3, Kind::Button, "Under");
    place(&mut under, 600.0, 40.0);
    let mut half = node(4, Kind::Button, "Half");
    place(&mut half, 460.0, 100.0);
    let mut app = Script::new(tree([keyboard, key, under, half]), nothing);
    let covered = app.act(Action::Tap(labelled("Under")));
    assert!(matches!(covered, Err(ActError::Covered { .. })));
    app.act(Action::Tap(labelled("q"))).unwrap();
    app.sent.clear();
    app.act(Action::Tap(labelled("Half"))).unwrap();
    assert_eq!(tapped_at(&app.sent).y, 480.0);

    let mut ok = node(6, Kind::Button, "OK");
    ok.parent = Some(1);
    let mut app = Script::new(
        tree([
            node(1, Kind::Button, "Behind"),
            node(5, Kind::Alert, "Sure?"),
            ok,
        ]),
        nothing,
    );
    let behind = app.act(Action::Tap(labelled("Behind")));
    assert!(matches!(behind, Err(ActError::Covered { by, .. }) if by == "an alert (\"Sure?\")"));
    app.act(Action::Tap(labelled("OK"))).unwrap();
}

#[test]
fn a_tab_bar_covers_the_rows_that_go_on_under_it() {
    let place = |n: &mut Node, parent, y, height| {
        n.frame = Some(Rect::new(0.0, y, 400.0, height));
        n.visible = n.frame;
        n.parent = parent;
    };
    let mut nodes = [
        node(1, Kind::Table, "List"),
        node(2, Kind::Cell, "Under"),
        node(3, Kind::Cell, "Half"),
        node(4, Kind::Other, "Tab Bar"),
        node(5, Kind::Tab, "Home"),
    ];
    place(&mut nodes[0], None, 0.0, 800.0);
    place(&mut nodes[1], Some(0), 740.0, 60.0);
    place(&mut nodes[2], Some(0), 680.0, 60.0);
    place(&mut nodes[3], None, 720.0, 80.0);
    nodes[3].class = "UITabBar".into();
    place(&mut nodes[4], Some(3), 725.0, 50.0);
    let mut app = Script::new(tree(nodes), nothing);
    let covered = app.act(Action::Tap(labelled("Under"))).unwrap_err();
    assert_eq!(
        covered.to_string(),
        r#""Under" is behind the tab bar; scroll down a little"#
    );
    app.act(Action::Tap(labelled("Half"))).unwrap();
    assert_eq!(tapped_at(&app.sent).y, 700.0);
    app.act(Action::Tap(labelled("Home"))).unwrap();
}

#[test]
fn a_tab_bar_at_the_top_leaves_what_is_below_it() {
    let place = |n: &mut Node, parent, y, height| {
        n.frame = Some(Rect::new(0.0, y, 400.0, height));
        n.visible = n.frame;
        n.parent = parent;
    };
    let mut nodes = [
        node(1, Kind::ScrollView, "Page"),
        node(2, Kind::Image, "Tall"),
        node(3, Kind::Cell, "Half"),
        node(4, Kind::Cell, "Under"),
        node(5, Kind::Collection, "Bar"),
        node(6, Kind::Tab, "Home"),
        node(7, Kind::Other, "Home's own"),
        node(8, Kind::Keyboard, "Keyboard"),
    ];
    place(&mut nodes[0], None, 0.0, 800.0);
    place(&mut nodes[1], Some(0), 0.0, 800.0);
    place(&mut nodes[2], Some(0), 40.0, 60.0);
    // More of it is above the bar than below.
    place(&mut nodes[3], Some(0), 0.0, 76.0);
    place(&mut nodes[4], None, 30.0, 40.0);
    place(&mut nodes[5], Some(4), 30.0, 40.0);
    place(&mut nodes[6], Some(5), 30.0, 40.0);
    place(&mut nodes[7], None, 500.0, 300.0);
    for part in &mut nodes[5..7] {
        part.class = "_UIFloatingTabBarItemView".into();
    }
    let mut app = Script::new(tree(nodes), nothing);
    let mut tapped = |name| {
        app.sent.clear();
        app.act(Action::Tap(labelled(name)))
            .map(|_| tapped_at(&app.sent).y)
    };
    // Between the bar and the keyboard.
    assert_eq!(tapped("Tall"), Ok(285.0));
    assert_eq!(tapped("Half"), Ok(85.0));
    assert!(matches!(tapped("Under"), Err(ActError::Covered { .. })));
    assert_eq!(tapped("Home"), Ok(50.0));
}

/// A list that fills the screen, with a title bar over it and `rows` in it.
fn under_a_title(large: bool, rows: &[(&str, f64, f64)]) -> Vec<Node> {
    let place = |n: &mut Node, parent, area: Rect| {
        n.frame = Some(area);
        n.visible = area.intersection(&crate::testing::screen().bounds());
        n.parent = parent;
    };
    let mut nodes = vec![
        node(1, Kind::NavigationBar, "Settings"),
        node(2, Kind::Button, "Edit"),
        node(3, Kind::Table, "List"),
    ];
    let height = if large { 106.0 } else { 54.0 };
    place(&mut nodes[0], None, Rect::new(0.0, 60.0, 400.0, height));
    place(&mut nodes[1], Some(0), Rect::new(330.0, 64.0, 54.0, 36.0));
    place(&mut nodes[2], None, Rect::new(0.0, 0.0, 400.0, 800.0));
    for (number, (name, y, height)) in (10..).zip(rows) {
        let mut row = node(number, Kind::Slider, name);
        place(&mut row, Some(2), Rect::new(30.0, *y, 330.0, *height));
        nodes.push(row);
    }
    nodes
}

#[test]
fn nothing_is_touched_that_is_under_a_title_bar() {
    let rows = [
        ("Lamps", -19.0, 31.0),
        ("Horn", 72.0, 34.0),
        ("Half", 100.0, 40.0),
        ("Free", 200.0, 30.0),
    ];
    let lamps = || labelled("Lamps");
    let free = || labelled("Free");
    let drag = |from, to| Action::Drag {
        from,
        to,
        time: 300 * MS,
        hold: Duration::ZERO,
        rest: Duration::ZERO,
    };
    for action in [
        Action::Tap(lamps()),
        Action::Tap(labelled("Horn")),
        Action::DoubleTap(lamps()),
        Action::LongPress(lamps(), 500 * MS),
        Action::Pinch(lamps(), 2.0),
        drag(lamps(), End::Share(0.2)),
        drag(free(), End::Target(lamps())),
        type_into(Some(lamps()), "x", false),
    ] {
        let mut app = Script::new(tree(under_a_title(false, &rows)), nothing);
        let error = app.act(action.clone()).unwrap_err().to_string();
        assert!(
            error.ends_with("is behind the title bar; scroll up a little"),
            "{action:?}: {error}"
        );
        assert!(app.sent.is_empty(), "{action:?}");
    }
    let mut app = Script::new(tree(under_a_title(false, &rows)), nothing);
    app.act(Action::Tap(labelled("Half"))).unwrap();
    assert_eq!(tapped_at(&app.sent).y, 127.0);
    app.sent.clear();
    app.act(Action::Tap(labelled("Edit"))).unwrap();
    assert_eq!(tapped_at(&app.sent).y, 82.0);
}

#[test]
fn a_large_title_that_scrolled_away_leaves_its_place_free() {
    let rows = [("Under", 70.0, 30.0), ("Free", 120.0, 30.0)];
    let covered = |nodes: Vec<Node>| {
        let tree = tree(nodes);
        [3, 4].map(|at| Covers::of(&tree).is_covered(&tree.nodes[at]))
    };
    assert_eq!(covered(under_a_title(true, &rows)), [true, false]);
    let mut nodes = under_a_title(true, &rows);
    let mut title = node(40, Kind::Text, "Settings");
    title.parent = Some(0);
    title.visible = Some(Rect::new(16.0, 118.0, 200.0, 41.0));
    nodes.push(title);
    assert_eq!(covered(nodes), [true, true]);
}

#[test]
fn bars_cover_only_what_is_in_their_own_layer() {
    let mut nodes = under_a_title(false, &[("Item", 70.0, 30.0)]);
    for at in [2, 3] {
        nodes[at].layer = Some(1);
    }
    nodes[0].layer = Some(0);
    let menu = tree(nodes.clone());
    assert!(!Covers::of(&menu).is_covered(&menu.nodes[3]));
    // The status bar is over everything that scrolls.
    nodes[3].visible = Some(Rect::new(30.0, 5.0, 330.0, 20.0));
    let menu = tree(nodes);
    assert!(Covers::of(&menu).is_covered(&menu.nodes[3]));
}

#[test]
fn a_toolbar_that_floats_covers_with_its_buttons_alone() {
    let mut nodes = under_a_title(false, &[("Row", 740.0, 30.0), ("Small", 740.0, 30.0)]);
    nodes[4].visible = Some(Rect::new(40.0, 740.0, 30.0, 30.0));
    let mut bar = node(50, Kind::Toolbar, "Toolbar");
    bar.class = "_UIFloatingBarContainerView".into();
    bar.visible = Some(Rect::new(0.0, 0.0, 400.0, 800.0));
    let mut share = node(51, Kind::Button, "Share");
    share.parent = Some(5);
    share.visible = Some(Rect::new(30.0, 735.0, 70.0, 40.0));
    nodes.extend([bar, share]);
    let mut app = Script::new(tree(nodes), nothing);
    app.act(Action::Tap(labelled("Row"))).unwrap();
    assert!(tapped_at(&app.sent).x > 100.0);
    app.sent.clear();
    let small = app.act(Action::Tap(labelled("Small")));
    assert!(matches!(small, Err(ActError::Covered { by, .. }) if by == "the toolbar"));
    app.act(Action::Tap(labelled("Share"))).unwrap();
}

/// Two items of a floating toolbar, which take touches from 100 to 180 and from
/// 182 to 398, over what is at 730 to 760.
fn floating_items() -> Vec<Node> {
    let mut nodes = under_a_title(false, &[("Row", 730.0, 30.0)]);
    nodes[3].visible = Some(Rect::new(0.0, 730.0, 400.0, 30.0));
    nodes[3].frame = nodes[3].visible;
    let mut bar = node(50, Kind::Toolbar, "Toolbar");
    bar.class = "_UIFloatingBarContainerView".into();
    nodes.push(bar);
    for (number, x, width) in [(51, 118.0, 44.0), (52, 200.0, 180.0)] {
        let mut item = node(number, Kind::Button, "Item");
        item.parent = Some(4);
        item.visible = Some(Rect::new(x, 735.0, width, 40.0));
        nodes.push(item);
    }
    nodes
}

#[test]
fn what_several_things_leave_free_is_found() {
    let mut nodes = floating_items();
    nodes[3].kind = Kind::Button;
    let mut app = Script::new(tree(nodes), nothing);
    app.act(Action::Tap(labelled("Row"))).unwrap();
    assert_eq!(tapped_at(&app.sent).x, 50.0);
}

#[test]
fn a_slider_is_taken_by_its_thumb_or_said_to_be_covered() {
    let drag = |value: &str| {
        let mut nodes = floating_items();
        nodes[3].value = Some(value.into());
        let mut app = Script::new(tree(nodes), nothing);
        app.act(Action::Drag {
            from: labelled("Row"),
            to: End::Target(Target::Point(Point::new(200.0, 300.0))),
            time: 300 * MS,
            hold: Duration::ZERO,
            rest: Duration::ZERO,
        })
    };
    drag("5%").unwrap();
    let covered = drag("70%");
    assert!(matches!(covered, Err(ActError::Covered { by, .. }) if by == "the toolbar"));
}

#[test]
fn a_title_bar_of_a_half_sheet_leaves_what_is_below_and_above_it() {
    for bar in [310.0, 410.0, 600.0] {
        let rows = [("Above", bar - 60.0, 40.0), ("Below", bar + 80.0, 40.0)];
        let mut nodes = under_a_title(false, &rows);
        nodes[0].visible = Some(Rect::new(0.0, bar, 400.0, 54.0));
        let tree = tree(nodes);
        let covers = Covers::of(&tree);
        assert!(!covers.is_covered(&tree.nodes[3]), "above {bar}");
        assert!(!covers.is_covered(&tree.nodes[4]), "below {bar}");
    }
}

#[test]
fn a_title_bar_covers_up_to_the_top_of_its_sheet() {
    let mut nodes = under_a_title(false, &[("Row", 402.0, 8.0)]);
    let mut sheet = node(30, Kind::Sheet, "Sheet");
    sheet.visible = Some(Rect::new(0.0, 400.0, 400.0, 400.0));
    nodes[0].visible = Some(Rect::new(0.0, 410.0, 400.0, 54.0));
    nodes[0].parent = Some(4);
    nodes[2].parent = Some(4);
    nodes.push(sheet);
    let tree = tree(nodes);
    assert!(Covers::of(&tree).is_covered(&tree.nodes[3]));
}

#[test]
fn no_finger_of_a_pinch_lands_on_a_bar_over_its_target() {
    let mut nodes = under_a_title(false, &[("Photo", 80.0, 100.0)]);
    nodes[3].visible = Some(Rect::new(150.0, 80.0, 60.0, 100.0));
    nodes[3].frame = nodes[3].visible;
    let mut app = Script::new(tree(nodes), nothing);
    let pinch = app.act(Action::Pinch(labelled("Photo"), 0.5));
    assert!(matches!(pinch, Err(ActError::Covered { .. })), "{pinch:?}");
    assert!(app.sent.is_empty());
}

#[test]
fn a_covered_field_that_has_the_keyboard_is_typed_into() {
    let mut nodes = under_a_title(false, &[("Name", 70.0, 30.0)]);
    nodes[3].kind = Kind::TextField;
    nodes[3].editing = true;
    let mut app = Script::new(tree(nodes), nothing);
    app.act(type_into(Some(labelled("Name")), "x", false))
        .unwrap();
    assert!(app.sent.contains(&InputEvent::Text("x".into())));
}

#[test]
fn a_bar_at_the_top_says_to_scroll_up() {
    let mut nodes = under_a_title(false, &[("Row", 30.0, 20.0)]);
    nodes[0].class = "UITabBar".into();
    nodes[0].kind = Kind::Other;
    let mut app = Script::new(tree(nodes), nothing);
    let error = app.act(Action::Tap(labelled("Row"))).unwrap_err();
    assert!(
        error
            .to_string()
            .ends_with("the tab bar; scroll up a little")
    );
}

#[test]
fn a_tap_nothing_answers_waits_for_what_a_new_program_shows() {
    let screen = || tree([node(1, Kind::Button, "Sign in")]);
    let run = |starts: bool| {
        let mut app = Script::new(screen(), nothing);
        app.starts_program = starts;
        let question = tree([
            node(1, Kind::Button, "Sign in"),
            node(2, Kind::Alert, "Continue?"),
        ]);
        app.later.push((1500 * MS, question));
        app.act(Action::Tap(labelled("Sign in"))).unwrap()
    };
    assert!(!run(true).unanswered);
    let without = run(false);
    assert!(without.unanswered && without.timing.settle < 1000 * MS);
}

#[test]
fn an_interruption_lifts_the_finger_and_ends_the_action() {
    let mut app = Script::new(tree([node(1, Kind::Button, "Go")]), nothing);
    app.interrupt_at = Some(100 * MS);
    let drag = Action::Drag {
        from: labelled("Go"),
        to: End::Target(Target::Point(Point::new(300.0, 700.0))),
        time: Duration::from_secs(1),
        hold: Duration::ZERO,
        rest: Duration::ZERO,
    };
    let outcome = app.act(drag.clone()).unwrap();
    assert_eq!(outcome.stop, StopReason::Interrupted);
    assert_eq!(app.sent.last(), Some(&InputEvent::TouchUp));
    assert!(app.sent.len() < 10, "the rest of the drag was dropped");

    app.sent.clear();
    assert!(matches!(app.act(drag), Err(ActError::Interrupted)));
    assert!(app.sent.is_empty(), "nothing starts after an interruption");
}

#[test]
fn a_failure_says_whether_anything_was_sent() {
    let mut app = Script::new(tree([node(1, Kind::Button, "Go")]), nothing);
    app.refuses_input = true;
    let result = app.act(Action::Tap(labelled("Go")));
    assert!(matches!(result, Err(ActError::Device { sent: false, .. })));

    let mut app = Script::new(tree([node(1, Kind::Button, "Go")]), |_, _, app| {
        app.refuses_input = true;
    });
    let result = app.act(Action::Tap(labelled("Go")));
    assert!(matches!(result, Err(ActError::Device { sent: true, .. })));
}

#[test]
fn an_app_that_is_still_launching_is_waited_for() {
    let mut app = Script::new(tree([node(1, Kind::Button, "Go")]), nothing);
    app.failing_until = Duration::from_secs(1);
    app.act(Action::Tap(labelled("Go"))).unwrap();
    app.failing_until = Duration::from_secs(60);
    let result = app.act(Action::Tap(labelled("Go")));
    assert!(matches!(result, Err(ActError::Device { sent: false, .. })));
}

#[test]
fn a_screen_that_arrives_late_is_in_the_result() {
    let spinner = node(9, Kind::Spinner, "spinner");
    let mut app = Script::new(tree([node(1, Kind::Button, "Load")]), |event, now, app| {
        if *event == InputEvent::TouchUp {
            app.screen.nodes.push(node(9, Kind::Spinner, "spinner"));
            app.later = vec![(now + 900 * MS, tree([node(3, Kind::Text, "Loaded")]))];
        }
    });
    let outcome = app.act(Action::Tap(labelled("Load"))).unwrap();
    assert_eq!(outcome.stop, StopReason::Settled);
    assert_eq!(outcome.diff.added[0].name(), "Loaded");
    assert!(outcome.busy.is_empty());

    let mut app = Script::new(tree([node(1, Kind::Button, "Load")]), |_, _, app| {
        if app.screen.nodes.len() == 1 {
            app.screen.nodes.push(node(9, Kind::Spinner, "spinner"));
        }
    });
    let outcome = app.act(Action::Tap(labelled("Load"))).unwrap();
    assert_eq!(outcome.stop, StopReason::StillBusy);
    assert_eq!(outcome.busy, [spinner.element]);
}

#[test]
fn what_the_tree_cannot_show_is_in_the_result() {
    let mut screen = tree([node(1, Kind::Button, "Go")]);
    screen.unseen.push(Unseen {
        element: None,
        frame: None,
        reason: UnseenReason::OtherProcess,
    });
    let mut app = Script::new(screen, nothing);
    let outcome = app.act(Action::Tap(labelled("Go"))).unwrap();
    assert!(outcome.diff.is_empty() && outcome.unanswered);
    assert_eq!(outcome.unseen().len(), 1);
}

fn text_field(number: u32, name: &str, value: &str) -> Node {
    let mut n = node(number, Kind::TextField, name);
    n.value = Some(value.into());
    n
}

/// Behaves as text fields do: a tap gives the keyboard, text is appended and
/// the clearing shortcut empties the field.
fn fields(event: &InputEvent, _: Duration, app: &mut Script) {
    let nodes = &mut app.screen.nodes;
    match event {
        InputEvent::TouchDown {
            contacts: input::Contacts::One(p),
            ..
        } => {
            for n in nodes {
                n.editing = n.frame.unwrap().center() == *p;
            }
        }
        InputEvent::Text(text) => {
            for n in nodes.iter_mut().filter(|n| n.editing && !n.secure) {
                n.value.as_mut().unwrap().push_str(text);
            }
        }
        InputEvent::KeyDown(Key::BACKSPACE) => {
            for n in nodes.iter_mut().filter(|n| n.editing) {
                if n.secure {
                    n.secret_len = Some(0);
                } else {
                    n.value = Some(String::new());
                }
            }
        }
        InputEvent::KeyDown(k) if (0x04..=0x38).contains(&k.0) => {
            for n in nodes.iter_mut().filter(|n| n.editing && n.secure) {
                *n.secret_len.as_mut().unwrap() += 1;
            }
        }
        InputEvent::SetValue { element, text } => {
            let field = nodes.iter_mut().find(|n| n.element == *element).unwrap();
            match field.secure {
                true => field.secret_len = Some(text.chars().count()),
                false => field.value = Some(text.clone()),
            }
        }
        _ => {}
    }
}

fn type_into(field: Option<Target>, text: &str, replace: bool) -> Action {
    Action::Type {
        field,
        text: text.into(),
        replace,
    }
}

#[test]
fn typing_focuses_the_field_and_reads_the_text_back() {
    let mut app = Script::new(tree([text_field(1, "Name", "Ann")]), fields);
    let typed = |app: &mut Script, action| app.act(action).unwrap().typed;
    let append = type_into(Some(labelled("Name")), " ä漢", false);
    assert_eq!(typed(&mut app, append), Some(Confirmation::Exact));
    assert_eq!(app.screen.nodes[0].value.as_deref(), Some("Ann ä漢"));

    // It has the keyboard now, so it needs neither a name nor another tap.
    app.sent.clear();
    let replace = type_into(None, "Bo", true);
    assert_eq!(typed(&mut app, replace), Some(Confirmation::Exact));
    assert_eq!(app.screen.nodes[0].value.as_deref(), Some("Bo"));
    assert!(!app.sent.contains(&InputEvent::TouchUp));
}

#[test]
fn a_tap_that_only_closed_a_suggestion_is_repeated() {
    let mut app = Script::new(tree([text_field(1, "Name", "")]), |event, now, app| {
        let lifted = |e: &&InputEvent| **e == InputEvent::TouchUp;
        let is_down = matches!(event, InputEvent::TouchDown { .. });
        if !is_down || app.sent.iter().filter(lifted).count() == 1 {
            fields(event, now, app);
        }
    });
    let outcome = app.act(type_into(Some(labelled("Name")), "Bo", false));
    assert_eq!(outcome.unwrap().typed, Some(Confirmation::Exact));
}

#[test]
fn text_is_only_replaced_in_an_emptied_field() {
    // Loses the first backspace, as a page does whose field was just tapped.
    let mut app = Script::new(tree([text_field(1, "Name", "old")]), |event, now, app| {
        let backspaces = |e: &&InputEvent| **e == InputEvent::KeyDown(Key::BACKSPACE);
        if app.sent.iter().filter(backspaces).count() != 1 || !backspaces(&event) {
            fields(event, now, app);
        }
    });
    let outcome = app.act(type_into(Some(labelled("Name")), "new", true));
    assert_eq!(outcome.unwrap().typed, Some(Confirmation::Exact));
    assert_eq!(app.screen.nodes[0].value.as_deref(), Some("new"));

    let mut app = Script::new(tree([text_field(1, "Name", "old")]), |event, now, app| {
        if *event != InputEvent::KeyDown(Key::BACKSPACE) {
            fields(event, now, app);
        }
    });
    let refused = app.act(type_into(Some(labelled("Name")), "new", true));
    assert!(matches!(
        refused,
        Err(ActError::Refused(TypeRefusal::OldTextStays))
    ));
    assert_eq!(app.screen.nodes[0].value.as_deref(), Some("old"));
}

#[test]
fn a_field_of_a_page_is_emptied_without_shortcuts() {
    let in_page = |mut field: Node| {
        field.class = "WebAccessibilityObjectWrapper".into();
        field
    };
    let mut secret = text_field(1, "Name", "");
    (secret.value, secret.secure, secret.secret_len) = (None, true, Some(3));
    for (field, sets) in [
        (text_field(1, "Name", ""), 0),
        (text_field(1, "Name", "old"), 1),
        (secret, 1),
    ] {
        for text in ["new", ""] {
            let mut app = Script::new(tree([in_page(field.clone())]), fields);
            let outcome = app.act(type_into(Some(labelled("Name")), text, true));
            let expected = match field.secure {
                true => Confirmation::LengthOnly,
                false => Confirmation::Exact,
            };
            assert_eq!(outcome.unwrap().typed, Some(expected));
            let set = |e: &&InputEvent| matches!(e, InputEvent::SetValue { .. });
            assert_eq!(app.sent.iter().filter(set).count(), sets);
            assert!(!app.sent.contains(&InputEvent::KeyDown(Key::COMMAND)));
        }
    }

    // One that takes no value, such as one that can only be read.
    let field = in_page(text_field(1, "Name", "old"));
    let mut app = Script::new(tree([field]), |event, now, app| {
        let deletes = *event == InputEvent::KeyDown(Key::BACKSPACE);
        if !deletes && !matches!(event, InputEvent::SetValue { .. }) {
            fields(event, now, app);
        }
    });
    let refused = app.act(type_into(Some(labelled("Name")), "new", true));
    assert!(matches!(
        refused,
        Err(ActError::Refused(TypeRefusal::OldTextStays))
    ));
    assert_eq!(app.screen.nodes[0].value.as_deref(), Some("old"));
}

#[test]
fn a_page_that_is_still_loading_is_waited_for() {
    let page = || node(1, Kind::WebView, "web");
    let unseen = Unseen {
        element: Some(page().element),
        frame: page().frame,
        reason: UnseenReason::OtherProcess,
    };
    let mut loading = tree([page()]);
    loading.unseen = vec![unseen.clone()];
    let mut app = Script::new(loading.clone(), nothing);
    app.later = vec![(800 * MS, tree([page(), node(2, Kind::Button, "Buy")]))];
    assert!(app.act(Action::Tap(labelled("Buy"))).is_ok());

    let mut app = Script::new(loading, nothing);
    let Err(ActError::NotFound { unseen: told }) = app.act(Action::Tap(labelled("Buy"))) else {
        panic!("found nothing to tap");
    };
    assert_eq!(told, [unseen]);
}

#[test]
fn a_moving_target_is_tapped_where_it_stops() {
    let at = |x: f64| {
        let mut go = node(1, Kind::Button, "Go");
        go.frame.as_mut().unwrap().x = x;
        go.visible = go.frame;
        tree([go])
    };
    let mut app = Script::new(at(0.0), nothing);
    app.later = (1..=5)
        .map(|i| (i * 40 * MS, at(f64::from(i) * 20.0)))
        .collect();
    app.act(Action::Tap(labelled("Go"))).unwrap();
    assert_eq!(tapped_at(&app.sent).x, 150.0);
}

#[test]
fn a_web_page_is_given_time_to_take_touches() {
    let resolve = |class: &str| {
        let mut go = node(1, Kind::Button, "Go");
        go.class = class.into();
        let mut app = Script::new(tree([go]), nothing);
        let outcome = app.act(Action::Tap(labelled("Go"))).unwrap();
        outcome.timing.resolve
    };
    assert!(resolve("UIButton") < 60 * MS);
    assert!(resolve("WebAccessibilityObjectWrapper") >= 200 * MS);
}

#[test]
fn text_that_comes_late_is_waited_for() {
    let typed = |text: &str| {
        let field = text_field(1, "Name", "");
        let mut app = Script::new(tree([field]), |event, now, app| match event {
            InputEvent::Text(text) => {
                let (after, comes) = match text.as_str() {
                    "Bo" => (2000 * MS, "BO"),
                    "Cleo" => (60_000 * MS, "Cleo"),
                    text => (2000 * MS, text),
                };
                let mut taken = app.screen.clone();
                taken.nodes[0].value = Some(comes.into());
                app.later = vec![(now + after, taken)];
            }
            other => fields(other, now, app),
        });
        let outcome = app.act(type_into(Some(labelled("Name")), text, false));
        outcome.unwrap().typed
    };
    assert_eq!(typed("Ada"), Some(Confirmation::Exact));
    assert_eq!(typed("Bo"), Some(Confirmation::Differs));
    assert_eq!(typed("Cleo"), Some(Confirmation::Differs));
}

#[test]
fn an_app_that_changes_the_text_is_found_out() {
    let mut app = Script::new(
        tree([text_field(1, "Name", "")]),
        |event, now, app| match event {
            InputEvent::Text(t) => {
                fields(&InputEvent::Text(t.to_uppercase()), now, app);
            }
            other => fields(other, now, app),
        },
    );
    let outcome = app.act(type_into(Some(labelled("Name")), "abc", false));
    assert_eq!(outcome.unwrap().typed, Some(Confirmation::Differs));
}

#[test]
fn a_secure_field_gets_keys_or_its_value_set() {
    let mut password = node(1, Kind::TextField, "Password");
    password.secure = true;
    password.secret_len = Some(0);
    for (layout, text, by_keys) in [
        (KeyLayout::Us, "aB1", true),
        (KeyLayout::Us, "aä1", false),
        (KeyLayout::Unknown, "aB1", false),
    ] {
        let mut app = Script::new(tree([password.clone()]), fields);
        app.layout = layout;
        let outcome = app.act(type_into(Some(labelled("Password")), text, false));
        assert_eq!(outcome.unwrap().typed, Some(Confirmation::LengthOnly));
        let set = |e: &InputEvent| matches!(e, InputEvent::SetValue { .. });
        assert_eq!(app.sent.iter().any(set), !by_keys, "{text} {layout:?}");
        assert!(!app.sent.iter().any(|e| matches!(e, InputEvent::Text(_))));
    }
}

#[test]
fn text_without_a_field_to_take_it_is_refused() {
    let mut app = Script::new(tree([node(1, Kind::Button, "Go")]), nothing);
    let refused = |r: Result<Outcome, _>, why| matches!(r, Err(ActError::Refused(w)) if w == why);
    let blind = app.act(type_into(None, "a", false));
    assert!(refused(blind, TypeRefusal::NoFocusedField));
    let button = app.act(type_into(Some(labelled("Go")), "a", false));
    assert!(refused(button, TypeRefusal::NotATextField));
    assert!(app.sent.is_empty());

    // A field that never takes the keyboard.
    let mut app = Script::new(tree([text_field(1, "Name", "")]), nothing);
    let dead = app.act(type_into(Some(labelled("Name")), "a", false));
    assert!(refused(dead, TypeRefusal::NoFocusedField));
    assert!(app.now >= FOCUS_LIMIT);
}

#[test]
fn a_rotation_settles_on_the_turned_screen() {
    let mut app = Script::new(tree([node(1, Kind::Text, "a")]), |_, now, app| {
        let mut turned = app.screen.clone();
        turned.screen.rotation = Rotation::Counterclockwise;
        app.later = vec![(now + 150 * MS, turned)];
    });
    let outcome = app.act(Action::Rotate(Orientation::LandscapeLeft)).unwrap();
    assert_eq!(outcome.tree.screen.rotation, Rotation::Counterclockwise);
    assert!(!outcome.unanswered, "nothing else has to change");
}

#[test]
fn the_home_gesture_is_waited_for_until_the_app_is_gone() {
    let mut app = Script::new(tree([node(1, Kind::Text, "App")]), |event, now, app| {
        if *event == InputEvent::ButtonUp(Button::Home) {
            let mut home = tree([node(1, Kind::Button, "Maps")]);
            home.process = 99;
            app.later = vec![(now + 900 * MS, home)];
        }
    });
    let outcome = app.act(Action::PressButton(Button::Home)).unwrap();
    assert!(outcome.diff.process_changed);
    assert_eq!(outcome.tree.process, 99);
    let settled = outcome.timing.settle;
    assert!((900 * MS..1500 * MS).contains(&settled), "{settled:?}");

    // A button that changes nothing visible still comes to an end.
    let mut app = Script::new(tree([node(1, Kind::Text, "App")]), nothing);
    let outcome = app.act(Action::PressButton(Button::VolumeUp)).unwrap();
    assert_eq!(outcome.stop, StopReason::Settled);
    assert!(outcome.timing.settle >= 1200 * MS);
}

#[test]
fn a_gesture_on_a_point_stays_around_it() {
    let mut app = Script::new(tree([node(1, Kind::Text, "Map")]), nothing);
    let at = Point::new(100.0, 250.0);
    app.act(Action::Pinch(Target::Point(at), 2.0)).unwrap();
    let InputEvent::TouchDown {
        contacts: input::Contacts::Two(a, b),
        ..
    } = app.sent[0]
    else {
        panic!("{:?}", app.sent[0])
    };
    assert_eq!(a.toward(b, 0.5), at);
}

#[test]
fn a_device_that_is_folding_is_waited_for() {
    let window = |width: f64, height: f64| {
        let mut window = node(1, Kind::Window, "main");
        window.frame = Some(Rect::new(0.0, 0.0, width, height));
        window
    };
    let mut hidden = node(2, Kind::Button, "Go");
    hidden.visible = None;
    let go = node(2, Kind::Button, "Go");
    let mut app = Script::new(tree([window(600.0, 900.0), hidden]), nothing);
    app.later = vec![(800 * MS, tree([window(400.0, 800.0), go]))];
    app.act(Action::Tap(labelled("Go"))).unwrap();
}

#[test]
fn waiting_sends_nothing_and_ends_when_the_condition_holds() {
    let mut app = Script::new(tree([node(1, Kind::Text, "Loading")]), nothing);
    app.later
        .push((2000 * MS, tree([node(1, Kind::Text, "Ready")])));
    let ready = |tree: &UiTree| tree.nodes.iter().any(|n| n.name() == "Ready");
    let outcome = app.act_until(Action::Wait, Some(&ready)).unwrap();
    assert_eq!(outcome.met, Some(true));
    assert_eq!(outcome.stop, StopReason::Settled);
    assert!(app.now >= 2000 * MS && !outcome.unanswered);
    assert!(app.sent.is_empty());
}

#[test]
fn a_condition_that_never_holds_ends_at_the_limit() {
    let mut app = Script::new(tree([node(1, Kind::Text, "Loading")]), nothing);
    let outcome = app.act_until(Action::Wait, Some(&|_| false)).unwrap();
    assert_eq!(outcome.met, Some(false));
    let limit = SettlePolicy::default().limit;
    assert!(app.now >= limit && app.now < limit + 1000 * MS);
}

#[test]
fn pasted_text_goes_to_whatever_has_the_keyboard() {
    let mut app = Script::new(tree([node(1, Kind::Other, "Passcode")]), nothing);
    enter(&mut app, "12ab").unwrap();
    assert_eq!(app.sent, [InputEvent::Text("12ab".into())]);
}

#[test]
fn pasted_lines_become_one_in_a_field_of_one_line() {
    let pasted = |kind, text| {
        let mut field = text_field(1, "Name", "");
        (field.kind, field.editing) = (kind, true);
        let mut app = Script::new(tree([field]), nothing);
        enter(&mut app, text).unwrap();
        app.sent
    };
    let text = |text: &str| vec![InputEvent::Text(text.into())];
    assert_eq!(pasted(Kind::TextField, "a line\n"), text("a line"));
    assert_eq!(
        pasted(Kind::TextField, "one\r\ntwo\nthree\n\n"),
        text("one two three")
    );
    assert_eq!(pasted(Kind::TextField, "\n"), []);
    assert_eq!(pasted(Kind::TextView, "one\ntwo\n"), text("one\ntwo\n"));
}

#[test]
fn text_for_a_point_goes_to_the_field_there() {
    let at = |n: &Node| Some(Target::Point(n.frame.unwrap().center()));
    let mut first = text_field(1, "First", "kept");
    first.editing = true;
    let second = text_field(2, "Second", "");
    let button = node(3, Kind::Button, "Go");
    let values = |app: &Script| {
        let values = app.screen.nodes.iter().map(|n| n.value.clone());
        values.flatten().collect::<Vec<_>>()
    };
    // The focus takes a while to move, and until then the first field has it.
    let slowly = |event: &InputEvent, now: Duration, app: &mut Script| {
        if let InputEvent::TouchDown { .. } = event {
            let before = app.screen.clone();
            fields(event, now, app);
            let after = std::mem::replace(&mut app.screen, before);
            app.later = vec![(now + 400 * MS, after)];
        } else {
            fields(event, now, app);
        }
    };
    let screen = tree([first.clone(), second.clone(), button.clone()]);
    let mut app = Script::new(screen.clone(), slowly);
    let typed = app.act(type_into(at(&second), "new", true)).unwrap();
    assert_eq!(typed.target.unwrap().name(), "Second");
    assert_eq!(values(&app), ["kept", "new"]);

    // Nothing there takes text, so the field that had the keyboard keeps it.
    let mut app = Script::new(screen.clone(), nothing);
    let refused = app.act(type_into(at(&button), "lost", true));
    assert!(matches!(refused, Err(ActError::Refused(_))), "{refused:?}");
    assert_eq!(values(&app), ["kept", ""]);
    assert_eq!(app.sent.len(), 2, "one tap: {:?}", app.sent);

    // The on-screen keyboard is there, whose keys type into that field.
    let mut keyboard = node(5, Kind::Keyboard, "Keyboard");
    keyboard.frame = Some(Rect::new(0.0, 500.0, 400.0, 300.0));
    keyboard.visible = keyboard.frame;
    let mut app = Script::new(tree([first.clone(), keyboard.clone()]), nothing);
    let refused = app.act(type_into(at(&keyboard), "lost", true));
    assert!(matches!(refused, Err(ActError::Refused(_))), "{refused:?}");
    assert!(app.sent.is_empty());

    // The field that has it already is there.
    let mut app = Script::new(screen, fields);
    app.act(type_into(at(&first), "new", true)).unwrap();
    assert_eq!(values(&app), ["new", ""]);

    // It lies under another one, which doesn't get the keyboard.
    let mut over = text_field(4, "Over", "");
    over.frame = first.frame;
    over.visible = first.visible;
    let mut app = Script::new(tree([first.clone(), over]), nothing);
    let refused = app.act(type_into(at(&first), "lost", true));
    assert!(matches!(refused, Err(ActError::Refused(_))), "{refused:?}");
}

#[test]
fn what_is_behind_a_sheet_is_not_touched_and_told_as_that() {
    let mut add = node(1, Kind::Button, "Add");
    add.visible = None;
    add.behind = Some("a sheet (\"New item\")".into());
    let mut app = Script::new(tree([add, node(2, Kind::Button, "Save")]), nothing);
    let error = app.act(Action::Tap(labelled("Add"))).unwrap_err();
    assert_eq!(
        error.to_string(),
        "\"Add\" is behind a sheet (\"New item\"); close it first"
    );
    assert!(app.sent.is_empty());
    let covered = |at: usize| Covers::of(&app.screen).is_covered(&app.screen.nodes[at]);
    assert_eq!([covered(0), covered(1)], [true, false]);
}

#[test]
fn what_has_no_known_place_is_refused_with_what_to_do() {
    let mut save = text_field(1, "Save", "");
    save.unplaced = true;
    save.frame = None;
    let mut app = Script::new(tree([save]), nothing);
    let into = type_into(Some(labelled("Save")), "x", true);
    for action in [Action::Tap(labelled("Save")), into] {
        let error = app.act(action).unwrap_err().to_string();
        assert!(
            error.ends_with("take a screenshot and tap by place"),
            "{error}"
        );
    }
    assert!(app.sent.is_empty());
}

#[test]
fn a_field_without_a_place_takes_text_once_it_has_the_keyboard() {
    let mut field = text_field(1, "User", "");
    (field.unplaced, field.frame, field.editing) = (true, None, true);
    let mut app = Script::new(tree([field]), nothing);
    let _ = app.act(type_into(Some(labelled("User")), "ada", false));
    let typed = |e: &InputEvent| matches!(e, InputEvent::Text(text) if text == "ada");
    assert!(app.sent.iter().any(typed), "{:?}", app.sent);
}

#[test]
fn what_is_disabled_is_only_touched_by_its_place() {
    let mut save = text_field(1, "Save", "");
    save.disabled = true;
    let at = save.frame.unwrap().center();
    let mut app = Script::new(tree([save]), nothing);
    let hold = Action::LongPress(labelled("Save"), 500 * MS);
    let into = type_into(Some(labelled("Save")), "x", true);
    for action in [Action::Tap(labelled("Save")), hold, into] {
        let error = app.act(action).unwrap_err();
        assert_eq!(error.to_string(), "\"Save\" is disabled");
    }
    assert!(app.sent.is_empty());
    app.act(Action::Tap(Target::Point(at))).unwrap();
    assert_eq!(tapped_at(&app.sent), at);
}

#[test]
fn where_a_touch_goes_is_told_before_it_and_only_if_it_goes_there() {
    let go = node(1, Kind::Button, "Go");
    let mut app = Script::new(tree([go.clone()]), nothing);
    let long = Duration::from_millis(800);
    app.act(Action::LongPress(labelled("Go"), long)).unwrap();
    let frame = go.frame.unwrap();
    let aim = Aim {
        second: None,
        element: Some((go, frame)),
        at: frame.center(),
        hold: Some(long),
    };
    assert_eq!(app.aimed, [aim]);
    app.aimed.clear();
    assert!(app.act(Action::Tap(labelled("Nope"))).is_err());
    app.act(Action::Wait).unwrap();
    assert_eq!(app.aimed, []);
}

#[test]
fn a_touch_waits_until_the_picture_is_at_rest() {
    let screen = || tree([node(1, Kind::Button, "Save")]);
    let first_touch = |event: &InputEvent, now: Duration, app: &mut Script| {
        if matches!(event, InputEvent::TouchDown { .. }) {
            assert!(now >= app.moving_until || now > STILL_LIMIT);
        }
    };
    let resolve = |moving_until| {
        let mut app = Script::new(screen(), first_touch);
        app.moving_until = moving_until;
        let outcome = app.act(Action::Tap(labelled("Save"))).unwrap();
        assert_eq!(app.sent.len(), 2, "one tap");
        outcome.timing.resolve
    };
    let still = resolve(Duration::ZERO);
    assert_eq!(resolve(still), still);
    assert!(resolve(500 * MS) < 600 * MS);
    // One that never rests is tapped all the same.
    assert!(resolve(Duration::MAX) < STILL_LIMIT + still * 2);
}

#[test]
fn a_touch_waits_until_a_turn_is_over_and_is_refused_if_it_does_not_end() {
    let tap = |target: Target, turning_until| {
        let mut app = Script::new(tree([node(1, Kind::Button, "Save")]), nothing);
        app.turning = Some((Duration::ZERO, turning_until));
        // The button is elsewhere once the turn is over.
        let mut moved = node(1, Kind::Button, "Save");
        let after = Rect::new(200.0, 300.0, 40.0, 40.0);
        (moved.frame, moved.visible) = (Some(after), Some(after));
        app.later.push((2000 * MS, tree([moved])));
        let result = app.act(Action::Tap(target));
        (result.map(|_| tapped_at(&app.sent)), app.sent.len())
    };
    let moved = Point::new(220.0, 320.0);
    assert_eq!(tap(labelled("Save"), 3000 * MS), (Ok(moved), 2));
    let refused = || (Err(ActError::Turning), 0);
    assert_eq!(tap(labelled("Save"), Duration::MAX), refused());
    assert_eq!(tap(Target::Point(moved), Duration::MAX), refused());
}

#[test]
fn a_turn_that_begins_during_the_wait_for_another_thing_is_waited_for() {
    let mut app = Script::new(tree([node(1, Kind::Button, "Save")]), |event, now, _| {
        if matches!(event, InputEvent::TouchDown { .. }) {
            assert!(now >= 1500 * MS);
        }
    });
    app.moving_until = 300 * MS;
    app.turning = Some((300 * MS, 1500 * MS));
    app.act(Action::Tap(labelled("Save"))).unwrap();
    assert_eq!(app.sent.len(), 2);
}

#[test]
fn what_touches_nothing_does_not_wait_for_the_picture() {
    let mut app = Script::new(tree([node(1, Kind::Button, "Save")]), nothing);
    app.moving_until = Duration::MAX;
    let press = Action::PressButton(Button::Home);
    assert!(app.act(press).unwrap().timing.resolve < 100 * MS);
}

#[test]
fn an_element_is_touched_where_it_says() {
    let whole = Rect::new(36.0, 350.0, 330.0, 34.0);
    let value = Point { x: 331.5, y: 367.0 };
    let tapped = |kind: Kind, point: Point, visible: Rect| {
        let mut picker = node(1, kind, "Priority, None");
        (picker.frame, picker.visible, picker.point) = (Some(whole), Some(visible), Some(point));
        let mut app = Script::new(tree([picker]), nothing);
        app.act(Action::Tap(labelled("Priority, None"))).unwrap();
        tapped_at(&app.sent)
    };
    assert_eq!(tapped(Kind::Button, value, whole), value);
    // Not where that can't be seen.
    let part = Rect::new(36.0, 350.0, 200.0, 34.0);
    assert_eq!(tapped(Kind::Button, value, part), part.center());
    // It would put the cursor before the text.
    let first = Point { x: 41.0, y: 355.0 };
    assert_eq!(tapped(Kind::TextView, first, whole), whole.center());
}

/// A list without its button "Sort" while the menu of that folds back.
fn closing() -> UiTree {
    UiTree {
        closing: true,
        ..tree([node(1, Kind::Text, "Milk")])
    }
}

#[test]
fn an_action_ends_once_a_menu_has_folded_back() {
    fn all() -> UiTree {
        tree([node(1, Kind::Text, "Milk"), node(2, Kind::Button, "Sort")])
    }
    let menu = tree([node(9, Kind::Button, "By price")]);
    let mut app = Script::new(menu, |event, now, app| {
        if *event == InputEvent::TouchUp {
            app.screen = closing();
            app.later.push((now + 1300 * MS, all()));
        }
    });
    let outcome = app.act(Action::Tap(labelled("By price"))).unwrap();
    assert_eq!(outcome.stop, StopReason::Settled);
    assert_eq!(outcome.tree, all());
}

#[test]
fn what_is_missing_under_a_menu_that_closes_is_waited_for() {
    let mut app = Script::new(closing(), nothing);
    let sort = node(2, Kind::Button, "Sort");
    let all = tree([node(1, Kind::Text, "Milk"), sort.clone()]);
    app.later.push((700 * MS, all));
    app.act(Action::Tap(Target::Element(sort.element))).unwrap();
    assert_eq!(tapped_at(&app.sent), sort.frame.unwrap().center());

    // What is there is tapped at once.
    let mut app = Script::new(closing(), nothing);
    let outcome = app.act(Action::Tap(labelled("Milk"))).unwrap();
    assert!(outcome.timing.resolve < 200 * MS);
}

fn drag(from: &str, to: End, hold: Duration) -> Action {
    Action::Drag {
        from: labelled(from),
        to,
        time: 320 * MS,
        hold,
        rest: 200 * MS,
    }
}

fn fingers(events: &[InputEvent]) -> Vec<input::Contacts> {
    let at = |e: &InputEvent| match e {
        InputEvent::TouchDown { contacts, .. } | InputEvent::TouchMove(contacts) => Some(*contacts),
        _ => None,
    };
    events.iter().filter_map(at).collect()
}

fn rows() -> UiTree {
    tree((1..=9).map(|n| node(n, Kind::Cell, &format!("Row {n}"))))
}

#[test]
fn a_drag_that_holds_goes_to_where_its_end_is_by_then() {
    let to = |app: &mut Script, hold| {
        let end = End::Target(labelled("Row 4"));
        app.act(drag("Row 2", end, hold)).unwrap();
        let input::Contacts::One(at) = *fingers(&app.sent).last().unwrap() else {
            panic!("two fingers")
        };
        assert_eq!(app.sent.last(), Some(&InputEvent::TouchUp));
        at
    };
    // Rows move down as one is picked up.
    let lifts = |event: &InputEvent, _: Duration, app: &mut Script| {
        if let InputEvent::TouchDown { .. } = event {
            for n in &mut app.screen.nodes[2..] {
                let moved = n.frame.map(|f| Rect { y: f.y + 30.0, ..f });
                (n.frame, n.visible) = (moved, moved);
            }
        }
    };
    let middle = |app: &Script| app.screen.nodes[3].frame.unwrap().center();
    let mut app = Script::new(rows(), lifts);
    let at = to(&mut app, 600 * MS);
    assert_eq!(at, middle(&app));
    assert_eq!(app.aimed[0].hold, Some(600 * MS));

    // One that is gone by then is gone to where it was.
    let mut app = Script::new(rows(), |event, _, app| {
        if let InputEvent::TouchDown { .. } = event {
            app.screen.nodes.truncate(2);
        }
    });
    assert_eq!(
        to(&mut app, 600 * MS),
        middle(&Script::new(rows(), nothing))
    );
}

#[test]
fn a_drag_is_refused_before_any_finger_is_down() {
    let mut screen = rows();
    screen.nodes[3].visible = None;
    screen.nodes[4].disabled = true;
    let mut app = Script::new(screen, nothing);
    let gone = app.act(drag("Row 2", End::Target(labelled("Row 4")), 600 * MS));
    assert!(matches!(gone, Err(ActError::OffScreen(_))), "{gone:?}");
    let disabled = app.act(drag(
        "Row 5",
        End::Target(labelled("Row 2")),
        Duration::ZERO,
    ));
    assert!(matches!(disabled, Err(ActError::Disabled(_))));
    let share = app.act(drag("Row 2", End::Share(0.5), Duration::ZERO));
    assert!(matches!(share, Err(ActError::NoTrack(_))), "{share:?}");
    assert!(app.sent.is_empty());
}

#[test]
fn a_slider_is_taken_by_its_thumb() {
    let mut slider = node(1, Kind::Slider, "Volume");
    slider.value = Some("20%".into());
    slider.frame = Some(Rect::new(0.0, 100.0, 230.0, 30.0));
    slider.visible = slider.frame;
    let mut app = Script::new(tree([slider]), nothing);
    let mut ends = |to| {
        app.sent.clear();
        app.act(drag("Volume", to, Duration::ZERO)).unwrap();
        let all = fingers(&app.sent);
        match (all[0], all[all.len() - 1]) {
            (input::Contacts::One(from), input::Contacts::One(to)) => (from, to),
            _ => panic!("two fingers"),
        }
    };
    let (from, to) = ends(End::Share(0.75));
    assert!((from.x - 56.5).abs() < 1e-9 && (to.x - 163.75).abs() < 1e-9);
    assert_eq!((from.y, to.y), (115.0, 115.0));
    let place = Point::new(200.0, 300.0);
    assert_eq!(ends(End::Target(Target::Point(place))), (from, place));
}

/// A slider of 235 points, so 200 for the thumb, whose thumb is at `along` of
/// its way and says `value`.
fn slider(along: f64, value: &str) -> Node {
    let mut slider = node(11, Kind::Slider, "Volume");
    slider.value = Some(value.into());
    slider.frame = Some(Rect::new(30.0, 100.0, 235.0, 30.0));
    slider.visible = slider.frame;
    slider.point = Some(Point::new(47.5 + 200.0 * along, 115.0));
    slider
}

#[test]
fn a_slider_ends_where_it_was_asked_to_be() {
    // The thumb takes 20 points of a finger's way to be taken, and goes by
    // steps of a tenth or by none.
    fn follow(app: &mut Script, step: f64) {
        let all = fingers(&app.sent);
        let (Some(input::Contacts::One(from)), Some(input::Contacts::One(at))) =
            (all.first(), all.last())
        else {
            return;
        };
        let way = at.x - from.x;
        let moved = way.signum() * (way.abs() - 20.0).max(0.0);
        let along = (from.x - 47.5 + moved) / 200.0;
        let along = match step > 0.0 {
            true => (along / step).round() * step,
            false => along,
        };
        let along = along.clamp(0.0, 1.0);
        let slider = &mut app.screen.nodes[0];
        slider.point = Some(Point::new(47.5 + 200.0 * along, 115.0));
        if slider.value.as_ref().is_some_and(|v| v.ends_with('%')) {
            let is_reversed = from.x > 147.5;
            let told = if is_reversed { 1.0 - along } else { along };
            slider.value = Some(format!("{:.0} %", told * 100.0));
        }
    }
    let ends = |mut app: Script, share| {
        app.act(drag("Volume", End::Share(share), Duration::ZERO))
            .unwrap();
        assert_eq!(app.sent.last(), Some(&InputEvent::TouchUp));
        (app.screen.nodes[0].point.unwrap().x - 47.5) / 200.0
    };
    let smooth = |along, value| {
        Script::new(tree([slider(along, value)]), |event, _, app| {
            if matches!(event, InputEvent::TouchMove(_)) {
                follow(app, 0.0);
            }
        })
    };
    // The screen ends before the finger gets there, so it goes twice.
    let mut narrow = smooth(0.9, "90 %");
    let frame = Some(Rect::new(0.0, 100.0, 235.0, 30.0));
    let node = &mut narrow.screen.nodes[0];
    (node.frame, node.visible) = (frame, frame);
    node.point = Some(Point::new(17.5 + 180.0, 115.0));
    narrow
        .act(drag("Volume", End::Share(0.0), Duration::ZERO))
        .unwrap();
    let is_down = |e: &&InputEvent| matches!(e, InputEvent::TouchDown { .. });
    assert_eq!(narrow.sent.iter().filter(is_down).count(), 2);

    let near = |a: f64, b: f64| assert!((a - b).abs() < 0.01, "{a} for {b}");
    near(ends(smooth(0.2, "20 %"), 0.75), 0.75);
    // At either end the thumb is all the way there.
    assert_eq!(ends(smooth(0.2, "20 %"), 1.0), 1.0);
    assert_eq!(ends(smooth(0.2, "20 %"), 0.0), 0.0);
    // One that tells no percentage goes by its thumb.
    near(ends(smooth(0.2, "10 songs"), 0.75), 0.75);
    // Read from the right, its least is there.
    near(ends(smooth(0.8, "20 %"), 0.75), 0.25);
    let stepped = Script::new(tree([slider(0.2, "2 songs")]), |event, _, app| {
        if matches!(event, InputEvent::TouchMove(_)) {
            follow(app, 0.1);
        }
    });
    near(ends(stepped, 0.72), 0.7);
}

#[test]
fn a_thumb_that_is_out_of_sight_is_not_reached_for() {
    let mut half = slider(0.9, "90%");
    half.visible = Some(Rect::new(30.0, 100.0, 100.0, 30.0));
    let mut app = Script::new(tree([half]), nothing);
    let done = app.act(drag("Volume", End::Share(0.1), Duration::ZERO));
    assert!(matches!(done, Err(ActError::OffScreen(_))), "{done:?}");
    assert!(app.sent.is_empty());
}

#[test]
fn no_finger_stays_down_wherever_a_gesture_is_cut_short() {
    let row = || End::Target(labelled("Row 4"));
    for action in [
        drag("Row 2", row(), 600 * MS),
        drag("Row 2", row(), Duration::ZERO),
        Action::Pinch(labelled("Row 3"), 2.0),
        Action::DoubleTap(labelled("Row 3")),
        drag("Volume", End::Share(0.75), Duration::ZERO),
    ] {
        // How many fingers were put down but not lifted. One of two may be
        // down though putting them down failed, so that is lifted as well.
        let left_down = |sent: &[InputEvent]| {
            let of = |up: bool| {
                let is = |e: &&InputEvent| match e {
                    InputEvent::TouchUp => up,
                    InputEvent::TouchDown { .. } => !up,
                    _ => false,
                };
                sent.iter().filter(is).count() as i32
            };
            of(false) - of(true)
        };
        let screen = || {
            let mut screen = rows();
            screen.nodes.push(slider(0.2, "20%"));
            screen
        };
        for at in 0..60 {
            let mut app = Script::new(screen(), nothing);
            app.interrupt_at = Some(at * 20 * MS);
            let _ = app.act(action.clone());
            assert_eq!(left_down(&app.sent), 0, "{action:?} at {at}");

            let mut app = Script::new(screen(), nothing);
            app.fails_at = Some(at as usize);
            let _ = app.act(action.clone());
            assert!(left_down(&app.sent) <= 0, "{action:?} failing at {at}");
        }
    }
}

#[test]
fn a_pinch_tells_where_both_fingers_go() {
    let mut app = Script::new(rows(), nothing);
    app.act(Action::Pinch(labelled("Row 3"), 2.0)).unwrap();
    let aim = &app.aimed[0];
    let first = input::Contacts::Two(aim.at, aim.second.unwrap());
    assert_eq!(fingers(&app.sent)[0], first);
}
