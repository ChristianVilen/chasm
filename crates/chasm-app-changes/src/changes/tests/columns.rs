//! Selecting in side by side: a selection stays in the column it began in.

use chasm_ui::selectable::CopySelection;
use gpui::{Modifiers, Point};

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

fn side_by_side(
    hunks: &[&[&str]],
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, VisualTestContext) {
    let (view, mut window_cx) = tree_panel(&["a.txt"], cx);
    let cx = &mut window_cx;
    view.update(cx, |view, cx| view.set_split(true, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(1000.)));
    cx.run_until_parked_with_frame();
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
    cx.run_until_parked_with_frame();
    view.read_with(cx, |view, _| assert!(view.split_on));
    (view, window_cx)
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
    cx.run_until_parked_with_frame();
}

/// What copying puts on the test's clipboard; the text a search in files
/// would be filled with is the same.
fn copied(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(String::new()),
        );
        window.dispatch_action(Box::new(CopySelection), cx);
    });
    cx.run_until_parked_with_frame();
    let text = cx.update(|_, cx| {
        cx.read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text())
    });
    let text = text.unwrap_or_default();
    let focused = view.update_in(cx, |view, window, cx| view.focused_text(window, cx));
    assert_eq!(focused.unwrap_or_default(), text);
    text
}

/// The columns the selection is drawn in.
fn drawn(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<usize> {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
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
    let (view, mut cx) = side_by_side(&[FIRST, SECOND], cx);
    let cx = &mut cx;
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
    let (view, mut cx) = side_by_side(&[FIRST, SECOND], cx);
    let cx = &mut cx;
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
