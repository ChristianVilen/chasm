//! The unchanged lines around the changes: showing them, and what is shown
//! staying as the diff changes around it.

use chasm_ui::selectable::CopySelection;
use gpui::Modifiers;

use super::*;
use crate::chat::diff::Row;

const OLD: &str = "8c7e5a667f1b771847fe88c01c3de34413a1b220";
const NEW: &str = "1f7a7a472abf3dd9643fd615f6da379c4acb3e3a";
const NEWER: &str = "2e65efe2a145dda7ee51d1741299f848e5bf752e";

/// Lines the old file has: `line 1` to `line 200`.
const LINES: u32 = 200;

fn line(n: u32) -> String {
    format!("line {n}")
}

/// The patch, as git writes it with three lines of context, that puts each
/// of `changes`' lines in the place of its line of the old file.
fn patch_of(changes: &[(u32, &[&str])], new: &str) -> FilePatch {
    let mut hunks = Vec::new();
    let mut offset = 0;
    let mut end = 0;
    for (at, lines) in changes {
        let from = at - 3;
        end = at + 3;
        let same = |n: u32| format!(" {}", line(n));
        hunks.push(chasm_model::Hunk {
            old_start: from,
            new_start: from + offset,
            lines: (from..*at)
                .map(same)
                .chain([format!("-{}", line(*at))])
                .chain(lines.iter().map(|l| format!("+{l}")))
                .chain((at + 1..=end).map(same))
                .collect(),
        });
        offset += lines.len() as u32 - 1;
    }
    FilePatch::Hunks {
        hunks,
        within: Vec::new(),
        truncated: false,
        ends: Some(PatchEnds {
            old: OLD.into(),
            new: new.into(),
            after: LINES - end,
        }),
    }
}

/// Line 50 becomes two and line 120 another: 46 lines before, 63 between
/// and 77 after.
const TWO: &[(u32, &[&str])] = &[(50, &["new 50", "extra"]), (120, &["new 120"])];

/// Answers the patch asked for with `patch`.
#[track_caller]
fn told(view: &Entity<ChangesView>, patch: FilePatch, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| view.asked.first().map(|a| a.id));
    let body = Ok(FetchBody::ChangedFile { patch });
    answer(view, req.expect("the patch asked for"), body, cx);
}

fn panel(cx: &mut TestAppContext) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = tree_panel(&["a.txt"], cx);
    told(&view, patch_of(TWO, NEW), cx);
    (view, cx)
}

/// The unchanged lines asked for and not answered: the first and how many.
fn asked_for(
    view: &Entity<ChangesView>,
    cx: &mut VisualTestContext,
) -> Option<(FetchId, u32, u32)> {
    cx.run_until_parked();
    let out: Vec<FetchId> = view.read_with(cx, |view, _| {
        view.showing_more.iter().map(|a| a.id()).collect()
    });
    (fetches(view, cx).into_iter()).find_map(|(id, what)| match what {
        FetchReq::UnchangedLines {
            start, count, ends, ..
        } if out.contains(&id) => {
            assert_eq!(ends.old, OLD);
            Some((id, start, count))
        }
        _ => None,
    })
}

/// Answers the lines asked for; the first and how many they were.
#[track_caller]
fn lines_told(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> (u32, u32) {
    let (id, start, count) = asked_for(view, cx).expect("lines asked for");
    let lines = (start..start + count).map(line).collect();
    answer(view, id, Ok(FetchBody::UnchangedLines { lines }), cx);
    (start, count)
}

/// The rows as they read: the old and new numbers and the text, or how many
/// lines aren't shown.
fn rows(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let Some(Patch::Ready { prepared, .. }) = view.patches.get("a.txt") else {
            panic!("no rows");
        };
        read(prepared)
    })
}

fn read(prepared: &Prepared) -> Vec<String> {
    let number = |n: Option<u32>| n.map_or("-".to_owned(), |n| n.to_string());
    (prepared.rows.iter().enumerate())
        .map(|(row, what)| match what {
            Row::Hidden(h) => format!("⋯ {}", h.count),
            Row::Gap => "⋯".to_owned(),
            Row::Line { at, .. } => {
                let text = prepared.text(row).unwrap();
                format!("{} {} {text}", number(at.0), number(at.1))
            }
        })
        .collect()
}

/// The counts of the lines not shown, from the top.
fn hidden(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
    let mut rows = rows(view, cx);
    rows.retain(|row| row.starts_with('⋯'));
    rows
}

/// Where the row that reads `text` is drawn.
#[track_caller]
fn bounds(
    view: &Entity<ChangesView>,
    text: &str,
    cx: &mut VisualTestContext,
) -> gpui::Bounds<Pixels> {
    let row = (rows(view, cx).iter())
        .position(|row| row == text)
        .unwrap_or_else(|| panic!("no {text}"));
    view.read_with(cx, |view, _| {
        let item = view.item_of(0, "a.txt", row).expect("its item");
        view.list.bounds_for_item(item).expect("in view")
    })
}

#[track_caller]
fn click(view: &Entity<ChangesView>, text: &str, cx: &mut VisualTestContext) {
    let at = bounds(view, text, cx).center();
    cx.simulate_click(at, Modifiers::none());
}

fn press(view: &Entity<ChangesView>, keys: &str, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    cx.simulate_keystrokes(keys);
}

#[gpui::test]
fn a_click_shows_twenty_more_lines_and_the_view_stays(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    assert_eq!(hidden(&view, cx), ["⋯ 46", "⋯ 63", "⋯ 77"]);
    // Between two changes: the lines over the second, under the row.
    let above = bounds(&view, "49 49 line 49", cx).top();
    let row = bounds(&view, "⋯ 63", cx).top();
    click(&view, "⋯ 63", cx);
    // Asked for once.
    click(&view, "⋯ 63", cx);
    assert_eq!(lines_told(&view, cx), (97, 20));
    assert_eq!(asked_for(&view, cx), None);
    assert_eq!(hidden(&view, cx), ["⋯ 46", "⋯ 43", "⋯ 77"]);
    let now = rows(&view, cx);
    let at = now.iter().position(|row| row == "⋯ 43").unwrap();
    assert_eq!(now[at - 1], "53 54 line 53");
    assert_eq!(now[at + 1], "97 98 line 97");
    assert_eq!(now[at + 21], "117 118 line 117");
    assert_eq!(bounds(&view, "49 49 line 49", cx).top(), above);
    assert_eq!(bounds(&view, "⋯ 43", cx).top(), row);
    // Over the first change up, and under the last down.
    click(&view, "⋯ 46", cx);
    assert_eq!(lines_told(&view, cx), (27, 20));
    view.update(cx, |view, _| {
        view.list.scroll_to_reveal_item(usize::MAX - 1)
    });
    view.update(cx, |view, cx| {
        view.jump(ListOffset {
            item_ix: view.items.len() - 5,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    click(&view, "⋯ 77", cx);
    assert_eq!(lines_told(&view, cx), (124, 20));
    assert_eq!(hidden(&view, cx), ["⋯ 26", "⋯ 43", "⋯ 57"]);
}

#[gpui::test]
fn lines_shown_whole_leave_no_row(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    press(&view, "shift-e", cx);
    assert_eq!(lines_told(&view, cx), (1, 46));
    assert_eq!(hidden(&view, cx), ["⋯ 63", "⋯ 77"]);
    assert_eq!(rows(&view, cx)[0], "1 1 line 1");
    // The keys go on to the next in view, three times twenty and the rest.
    view.update(cx, |view, cx| {
        view.jump(ListOffset {
            item_ix: 50,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    let asked: Vec<_> = (0..4)
        .map(|_| {
            press(&view, "e", cx);
            lines_told(&view, cx)
        })
        .collect();
    assert_eq!(asked, [(97, 20), (77, 20), (57, 20), (54, 3)]);
    assert_eq!(hidden(&view, cx), ["⋯ 77"]);
    // Both changes are in one run of lines, which a comment can span.
    view.read_with(cx, |view, _| {
        let Some(Patch::Ready { prepared, .. }) = view.patches.get("a.txt") else {
            panic!("no rows");
        };
        let last = prepared.rows.len() - 2;
        assert_eq!(review::reach(prepared, 0, last), last);
    });
}

#[gpui::test]
fn what_is_shown_stays_side_by_side_and_back(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    click(&view, "⋯ 63", cx);
    lines_told(&view, cx);
    let before = rows(&view, cx);
    cx.simulate_resize(gpui::size(px(1600.), px(1000.)));
    view.update(cx, |view, cx| view.set_split(true, cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.split_on));
    assert_eq!(rows(&view, cx), before);
    // It shows more there too, across both columns.
    click(&view, "⋯ 43", cx);
    assert_eq!(lines_told(&view, cx), (77, 20));
    view.read_with(cx, |view, _| {
        let row = (view.pairs["a.txt"].iter())
            .filter(|p| p.old == p.new)
            .count();
        // 40 shown, 12 lines of context and 3 rows of those not shown.
        assert_eq!(row, 40 + 12 + 3);
    });
    let shown = rows(&view, cx);
    view.update(cx, |view, cx| view.set_split(false, cx));
    cx.run_until_parked();
    assert_eq!(rows(&view, cx), shown);
}

#[gpui::test]
fn what_is_shown_stays_as_the_file_changes_elsewhere(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    click(&view, "⋯ 63", cx);
    lines_told(&view, cx);
    let before = rows(&view, cx);
    let again = |patch: FilePatch, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| view.refresh(cx));
        listed_files(&view, &["a.txt"], cx);
        told(&view, patch, cx);
    };
    // The file is as it was.
    again(patch_of(TWO, NEW), cx);
    assert_eq!(rows(&view, cx), before);

    // Line 20 is another too, so all after it moved down one.
    let three: &[(u32, &[&str])] = &[(20, &["new 20", "more"]), TWO[0], TWO[1]];
    again(patch_of(three, NEWER), cx);
    let now = rows(&view, cx);
    assert!(now.contains(&"97 99 line 97".to_owned()), "{now:?}");
    assert!(now.contains(&"116 118 line 116".to_owned()), "{now:?}");
    assert_eq!(hidden(&view, cx), ["⋯ 16", "⋯ 23", "⋯ 43", "⋯ 77"]);

    // A line that was shown is changed: it shows as that, once.
    let shown: &[(u32, &[&str])] = &[TWO[0], (100, &["new 100"]), TWO[1]];
    again(patch_of(shown, NEW), cx);
    let now = rows(&view, cx);
    let of = |n: &str| now.iter().filter(|r| r.ends_with(n)).count();
    assert_eq!(
        (of(" line 100"), of(" new 100"), of(" line 101")),
        (1, 1, 1)
    );
    assert!(now.contains(&"100 - line 100".to_owned()), "{now:?}");

    // Compared with another version, none of it is known to be there.
    let FilePatch::Hunks { hunks, .. } = patch_of(TWO, NEW) else {
        unreachable!()
    };
    let other = FilePatch::Hunks {
        hunks,
        within: Vec::new(),
        truncated: false,
        ends: Some(PatchEnds {
            old: NEWER.into(),
            new: NEW.into(),
            after: 77,
        }),
    };
    again(other, cx);
    assert_eq!(hidden(&view, cx), ["⋯ 46", "⋯ 63", "⋯ 77"]);
}

#[gpui::test]
fn lines_of_a_version_no_longer_shown_are_dropped(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    click(&view, "⋯ 63", cx);
    let (id, ..) = asked_for(&view, cx).unwrap();
    // It is read against another version before the lines come.
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["a.txt"], cx);
    let mut patch = patch_of(TWO, NEW);
    if let FilePatch::Hunks {
        ends: Some(ends), ..
    } = &mut patch
    {
        ends.old = NEWER.into();
    }
    told(&view, patch, cx);
    let before = rows(&view, cx);
    let lines = vec!["not this file's".to_owned(); 20];
    answer(&view, id, Ok(FetchBody::UnchangedLines { lines }), cx);
    assert_eq!(rows(&view, cx), before);
}

#[gpui::test]
fn a_comment_on_lines_shown_stays_with_them(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    click(&view, "⋯ 63", cx);
    lines_told(&view, cx);
    let row = (rows(&view, cx).iter())
        .position(|r| r == "100 101 line 100")
        .unwrap();
    view.update_in(cx, |view, window, cx| {
        view.press(0, row, None, false, window, cx);
        view.open_draft(false, window, cx);
        view.editor.update(cx, |e, cx| e.set_text("why?", cx));
    });
    // More lines above it, as it is written.
    click(&view, "⋯ 43", cx);
    lines_told(&view, cx);
    view.update_in(cx, |view, window, cx| {
        assert!(view.items.iter().any(|i| matches!(i, Item::Draft(_))));
        view.add_comment(window, cx);
    });
    let under = |cx: &mut VisualTestContext| {
        let rows = rows(&view, cx);
        view.read_with(cx, |view, _| {
            let at = (view.items.iter()).position(|i| matches!(i, Item::Card(..)))?;
            match view.items[at - 1] {
                Item::Row(_, row) => Some(rows[row].clone()),
                _ => None,
            }
        })
    };
    assert_eq!(under(cx).as_deref(), Some("100 101 line 100"));
    view.read_with(cx, |view, _| {
        assert_eq!(view.pending()[0].place(), "a.txt:101");
    });
    // The file changed above it.
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["a.txt"], cx);
    let three: &[(u32, &[&str])] = &[(20, &["new 20", "more"]), TWO[0], TWO[1]];
    told(&view, patch_of(three, NEWER), cx);
    assert_eq!(under(cx).as_deref(), Some("100 102 line 100"));

    // Read afresh, as after a restart, its lines are asked for.
    view.update(cx, |view, cx| {
        view.patches.clear();
        view.relist();
        cx.notify();
    });
    told(&view, patch_of(three, NEWER), cx);
    assert_eq!(under(cx), None);
    assert_eq!(lines_told(&view, cx), (97, 7));
    assert_eq!(under(cx).as_deref(), Some("100 102 line 100"));
}

#[gpui::test]
fn going_to_a_comment_shows_its_lines(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    let anchor = Anchor {
        side: None,
        first: (Some(150), Some(151)),
        last: (Some(151), Some(152)),
        lines: vec![line(150), line(151)],
        range: "151-152".into(),
        excerpt: Vec::new(),
    };
    view.update(cx, |view, cx| view.go("a.txt".into(), anchor, cx));
    assert_eq!(lines_told(&view, cx), (147, 8));
    view.read_with(cx, |view, _| assert!(view.going.is_none()));
    bounds(&view, "150 151 line 150", cx);
}

#[gpui::test]
fn find_and_copy_take_lines_shown(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    view.update_in(cx, |view, window, cx| {
        view.open_find(Some("line 11"), window, cx);
        view.step_find(true, cx);
    });
    let found = |cx: &mut VisualTestContext| {
        let rows = rows(&view, cx);
        view.read_with(cx, |view, _| {
            let find = view.find.as_ref().unwrap();
            let at = &find.hits[find.current.unwrap()];
            (rows[at.row].clone(), find.hits.len())
        })
    };
    assert_eq!(found(cx), ("118 119 line 118".to_owned(), 3));
    click(&view, "⋯ 63", cx);
    lines_told(&view, cx);
    // Lines 110 to 116 match too, and the search is where it was.
    assert_eq!(found(cx), ("118 119 line 118".to_owned(), 10));
    view.update_in(cx, |view, window, cx| view.close_find(window, cx));
    cx.run_until_parked();

    let past = px(59.);
    let from = bounds(&view, "97 98 line 97", cx);
    let to = bounds(&view, "99 100 line 99", cx);
    let from = gpui::point(from.left() + past, from.center().y);
    let to = gpui::point(to.right() - px(20.), to.center().y);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    let copied = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        view.read_with(cx, |view, cx| view.selection.read(cx).selected_text())
    };
    cx.update(|window, cx| window.dispatch_action(Box::new(CopySelection), cx));
    assert_eq!(copied(cx), "line 97\nline 98\nline 99");
    // It goes with its lines as more are shown over them.
    click(&view, "⋯ 43", cx);
    lines_told(&view, cx);
    assert_eq!(copied(cx), "line 97\nline 98\nline 99");
}

#[gpui::test]
fn a_hunk_that_can_be_discarded_keeps_its_line(cx: &mut TestAppContext) {
    let (view, cx) = panel(cx);
    // As the panel lists it where hunks can be discarded.
    let bars = |view: &ChangesView| {
        let source = crate::changes::acting::Source::of(&patch_of(TWO, NEW), None);
        (source.is_some()).then(|| view.hunk_rows("a.txt"))
    };
    let starts = view.read_with(cx, |view, _| bars(view).unwrap());
    let of = |starts: &[usize], cx: &mut VisualTestContext| -> Vec<String> {
        let rows = rows(&view, cx);
        starts.iter().map(|row| rows[*row].clone()).collect()
    };
    let first = ["47 47 line 47", "117 118 line 117"];
    assert_eq!(of(&starts, cx), first);
    view.read_with(cx, |view, _| assert!(view.hidden_over(0, 1).is_some()));
    click(&view, "⋯ 63", cx);
    lines_told(&view, cx);
    let starts = view.read_with(cx, |view, _| bars(view).unwrap());
    assert_eq!(of(&starts, cx), first);
    view.read_with(cx, |view, _| assert!(view.hidden_over(0, 1).is_none()));
}

/// However lines are shown, each has its text and its numbers, and those not
/// shown are counted.
#[test]
fn every_line_is_shown_or_counted() {
    for seed in 0..60u64 {
        let mut state = seed + 1;
        let mut roll = |n: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let mut shown = crate::changes::unchanged::Shown::new();
        for _ in 0..roll(6) {
            let from = 1 + roll(u64::from(LINES)) as u32;
            let to = (from + roll(40) as u32).min(LINES);
            shown.extend((from..=to).map(|n| (n, line(n))));
        }
        let all: Vec<u32> = shown.keys().copied().collect();
        let Patch::Ready { prepared, .. } = prepare_showing("a.txt", &patch_of(TWO, NEW), shown)
        else {
            panic!("not ready");
        };
        let (mut old, mut new) = (1, 1);
        for (row, what) in prepared.rows.iter().enumerate() {
            match what {
                Row::Hidden(h) => {
                    assert_eq!((h.old, h.new), (old, new));
                    assert!((old..old + h.count).all(|n| !all.contains(&n)));
                    (old, new) = (old + h.count, new + h.count);
                }
                Row::Gap => panic!("a gap that says nothing"),
                Row::Line { at, .. } => {
                    if let Some(n) = at.0 {
                        assert_eq!(n, old);
                        assert_eq!(prepared.text(row), Some(line(n).as_str()));
                        old += 1;
                    }
                    if let Some(n) = at.1 {
                        assert_eq!(n, new);
                        new += 1;
                    }
                }
            }
        }
        assert_eq!((old, new), (LINES + 1, LINES + 2));
    }
}

#[test]
fn a_patch_that_doesn_t_tell_the_versions_has_plain_gaps() {
    let FilePatch::Hunks { hunks, .. } = patch_of(TWO, NEW) else {
        unreachable!()
    };
    let plain = |hunks: Vec<chasm_model::Hunk>, ends| {
        let patch = FilePatch::Hunks {
            hunks,
            within: Vec::new(),
            truncated: false,
            ends,
        };
        let Patch::Ready { prepared, .. } = prepare("a.txt", &patch) else {
            panic!("not ready");
        };
        read(&prepared).iter().filter(|r| *r == "⋯").count()
    };
    assert_eq!(plain(hunks.clone(), None), 1);
    // Hunks whose sides are apart by different counts aren't believed.
    let ends = PatchEnds {
        old: OLD.into(),
        new: NEW.into(),
        after: 0,
    };
    let mut off = hunks;
    off[1].new_start += 5;
    assert_eq!(plain(off, Some(ends)), 1);
}
