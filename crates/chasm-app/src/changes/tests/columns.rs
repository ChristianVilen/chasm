//! Selecting in side by side: a selection stays in the column it began in.

use chasm_ui::selectable::{CopySelection, SelectAllText};
use gpui::{Modifiers, MouseDownEvent, Point};

use super::*;

const LEFT: MouseButton = MouseButton::Left;

/// Rows 1 and 2 are removed, 3 to 7 added; row 1 is beside row 6, so the
/// left column is blank beside rows 3 to 5. Row 9 is the gap.
const FIRST: &[&str] = &[
    " keep one",
    "-wait(limit, 30);",
    "-the end",
    "+one",
    "+two",
    "+three",
    "+wait(limit, 60);",
    "+last",
    " keep two",
];
const SECOND: &[&str] = &[" far", "-old far", "+new far", " end"];

const OLD: &str = "keep one\nwait(limit, 30);\nthe end\nkeep two\nfar\nold far\nend";
const NEW: &str = "keep one\none\ntwo\nthree\nwait(limit, 60);\nlast\nkeep two\nfar\nnew far\nend";

fn side_by_side<'a>(
    hunks: &[&[&str]],
    cx: &'a mut TestAppContext,
) -> (Entity<ChangesView>, &'a mut VisualTestContext) {
    let (view, cx) = tree_panel(&["a.txt"], cx);
    view.update(cx, |view, cx| view.set_split(true, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(1000.)));
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| view.asked.first().map(|a| a.id));
    let patch = FilePatch::Hunks {
        hunks: (hunks.iter().enumerate())
            .map(|(i, lines)| chasm_model::Hunk {
                old_start: 1 + 100 * i as u32,
                new_start: 1 + 100 * i as u32,
                lines: lines.iter().map(|l| l.to_string()).collect(),
            })
            .collect(),
        within: Vec::new(),
        truncated: false,
        ends: None,
        ids: Default::default(),
    };
    let body = Ok(FetchBody::ChangedFile { patch });
    answer(&view, req.expect("the patch asked for"), body, cx);
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.split_on));
    (view, cx)
}

/// Where row `row` is drawn in `side`'s column: at its code's start, or past
/// its end.
fn at(
    view: &Entity<ChangesView>,
    row: usize,
    side: Side,
    end: bool,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    view.read_with(cx, |view, _| {
        let item = view.item_of(0, "a.txt", row).expect("its row");
        let bounds = view.list.bounds_for_item(item).expect("the row in view");
        let half = bounds.size.width / 2.;
        let left = bounds.left()
            + match side {
                Side::Old => px(0.),
                Side::New => half,
            };
        let x = match end {
            true => left + half - px(20.),
            // Just past the numbers and the sign.
            false => left + px(59.),
        };
        gpui::point(x, bounds.center().y)
    })
}

fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(from, LEFT, Modifiers::none());
    cx.simulate_mouse_move(to, LEFT, Modifiers::none());
    cx.simulate_mouse_up(to, LEFT, Modifiers::none());
    cx.run_until_parked();
}

fn click(at: Point<Pixels>, click_count: usize, modifiers: Modifiers, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent {
        button: LEFT,
        position: at,
        modifiers,
        click_count,
        first_mouse: false,
    });
    cx.simulate_mouse_up(at, LEFT, modifiers);
    cx.run_until_parked();
}

/// What copying puts on the test's clipboard; the text a search in files
/// would be filled with is the same.
fn copied(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        window.dispatch_action(Box::new(CopySelection), cx);
    });
    cx.run_until_parked();
    let text = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    let text = text.unwrap_or_default();
    let focused = view.update_in(cx, |view, window, cx| view.focused_text(window, cx));
    assert_eq!(focused.unwrap_or_default(), text);
    text
}

/// The columns the selection is drawn in.
fn drawn(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<usize> {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let mut columns: Vec<usize> = view.read_with(cx, |view, cx| {
        let selection = view.selection.read(cx);
        (selection.selection_rects().iter())
            .map(|((key, _), _)| key & 3)
            .collect()
    });
    columns.sort_unstable();
    columns.dedup();
    columns
}

#[gpui::test]
fn a_drag_copies_the_column_it_began_in(cx: &mut TestAppContext) {
    let (view, cx) = side_by_side(&[FIRST, SECOND], cx);
    for (side, text, column) in [(Side::Old, OLD, 1), (Side::New, NEW, 2)] {
        let other = match side {
            Side::Old => Side::New,
            Side::New => Side::Old,
        };
        let from = at(&view, 0, side, false, cx);
        let to = at(&view, 13, side, true, cx);
        drag(from, to, cx);
        assert_eq!(copied(&view, cx), text);
        assert_eq!(drawn(&view, cx), [column]);
        // Upwards.
        drag(to, from, cx);
        assert_eq!(copied(&view, cx), text);
        // Under the last row, in the other column.
        let mut below = at(&view, 13, other, true, cx);
        below.y += px(60.);
        drag(from, below, cx);
        assert_eq!(copied(&view, cx), text);
        // Up past the file's header and out of the window.
        drag(to, gpui::point(px(-10.), px(-10.)), cx);
        assert_eq!(copied(&view, cx), text);
        assert_eq!(drawn(&view, cx), [column]);
    }
}

#[gpui::test]
fn a_drag_ends_at_a_blank_or_beside_the_other_column(cx: &mut TestAppContext) {
    let (view, cx) = side_by_side(&[FIRST, SECOND], cx);
    let old = |row, end, cx: &mut VisualTestContext| at(&view, row, Side::Old, end, cx);
    // Row 4's left half is blank.
    let (top, blank) = (old(0, false, cx), old(4, true, cx));
    drag(top, blank, cx);
    assert_eq!(copied(&view, cx), "keep one");
    let end = old(8, true, cx);
    drag(end, blank, cx);
    let below = "wait(limit, 30);\nthe end\nkeep two";
    assert_eq!(copied(&view, cx), below);
    // From the blank.
    drag(blank, end, cx);
    assert_eq!(copied(&view, cx), below);
    assert_eq!(drawn(&view, cx), [1]);
    // Over the other column's code, level with the left's row 8.
    let other = at(&view, 8, Side::New, true, cx);
    drag(top, other, cx);
    assert_eq!(copied(&view, cx), format!("keep one\n{below}"));
    // At the gap between the hunks.
    let gap = old(9, true, cx);
    drag(top, gap, cx);
    assert_eq!(copied(&view, cx), format!("keep one\n{below}"));
}

#[gpui::test]
fn clicks_keep_to_their_column(cx: &mut TestAppContext) {
    let (view, cx) = side_by_side(&[FIRST, SECOND], cx);
    let none = Modifiers::none();
    let old = at(&view, 0, Side::Old, false, cx);
    let new = at(&view, 0, Side::New, false, cx);
    for (point, column) in [(old, 1), (new, 2)] {
        click(point, 2, none, cx);
        assert_eq!(copied(&view, cx), "keep");
        click(point, 3, none, cx);
        assert_eq!(copied(&view, cx), "keep one");
        assert_eq!(drawn(&view, cx), [column]);
    }
    // A blank has no word or line.
    let blank = at(&view, 4, Side::Old, true, cx);
    for clicks in [2, 3] {
        click(blank, clicks, none, cx);
        assert_eq!(copied(&view, cx), "");
    }
    // A Shift-click extends in the first click's column, wherever it is.
    click(old, 1, none, cx);
    let end = at(&view, 13, Side::New, true, cx);
    click(end, 1, Modifiers::shift(), cx);
    assert_eq!(copied(&view, cx), OLD);
    assert_eq!(drawn(&view, cx), [1]);
}

#[gpui::test]
fn select_all_takes_both_columns_and_each_line_once(cx: &mut TestAppContext) {
    let (view, cx) = side_by_side(&[FIRST, SECOND], cx);
    let old = at(&view, 0, Side::Old, false, cx);
    click(old, 1, Modifiers::none(), cx);
    cx.update(|window, cx| window.dispatch_action(Box::new(SelectAllText), cx));
    cx.run_until_parked();
    let all = copied(&view, cx);
    let lines: Vec<&str> = all.lines().filter(|l| !l.is_empty()).collect();
    let rows: Vec<&str> = (FIRST.iter().chain(SECOND)).map(|l| &l[1..]).collect();
    assert_eq!(lines, rows);
    assert_eq!(drawn(&view, cx), [1, 2]);
    // A drag after it is in one column again.
    let to = at(&view, 13, Side::Old, true, cx);
    drag(old, to, cx);
    assert_eq!(copied(&view, cx), OLD);
}

#[gpui::test]
fn changing_the_layout_drops_the_selection(cx: &mut TestAppContext) {
    let (view, cx) = side_by_side(&[FIRST, SECOND], cx);
    let (from, to) = (
        at(&view, 0, Side::Old, false, cx),
        at(&view, 13, Side::Old, true, cx),
    );
    drag(from, to, cx);
    view.update(cx, |view, cx| view.set_split(false, cx));
    cx.run_until_parked();
    assert_eq!(copied(&view, cx), "");
    // Unified, a drag takes every line between its ends, and none that side
    // by side registered.
    let (from, to) = (
        at(&view, 0, Side::Old, false, cx),
        at(&view, 8, Side::Old, true, cx),
    );
    drag(from, to, cx);
    let rows: Vec<&str> = FIRST.iter().map(|l| &l[1..]).collect();
    assert_eq!(copied(&view, cx), rows.join("\n"));
    view.update(cx, |view, cx| view.set_split(true, cx));
    cx.run_until_parked();
    assert_eq!(copied(&view, cx), "");
}

/// Scrolled to where its column is blank, a drag ends after the column's
/// last line above.
#[gpui::test]
fn a_drag_scrolled_past_its_column_s_lines_takes_them_whole(cx: &mut TestAppContext) {
    let added: Vec<String> = (0..300).map(|i| format!("+new {i}")).collect();
    let mut lines = vec![" keep one", "-old one"];
    lines.extend(added.iter().map(String::as_str));
    lines.push(" keep two");
    let (view, cx) = side_by_side(&[&lines], cx);
    let from = at(&view, 0, Side::Old, false, cx);
    cx.simulate_mouse_down(from, LEFT, Modifiers::none());
    // Part of the way into the first line.
    cx.simulate_mouse_move(from + gpui::point(px(30.), px(0.)), LEFT, Modifiers::none());
    view.update(cx, |view, cx| {
        view.list.scroll_to(ListOffset {
            item_ix: 150,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    let to = from + gpui::point(px(40.), px(200.));
    cx.simulate_mouse_move(to, LEFT, Modifiers::none());
    cx.simulate_mouse_up(to, LEFT, Modifiers::none());
    cx.run_until_parked();
    let text = copied(&view, cx);
    assert!(text.starts_with("keep one"), "{text}");
    assert!(
        !text.contains("new 1") && !text.contains("keep two"),
        "{text}"
    );
}
