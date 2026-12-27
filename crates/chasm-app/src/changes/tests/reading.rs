//! The line read stays where it is on screen as what is around it changes.

use super::*;

/// Answers the patch asked for of `path` with `lines` from line 1.
fn patched_at(
    view: &Entity<ChangesView>,
    path: &str,
    lines: &[String],
    cx: &mut VisualTestContext,
) {
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| {
        (view.asked.iter())
            .find(|a| matches!(&a.what, FetchReq::ChangedFile { path: p, .. } if p == path))
            .map(|a| a.id)
    });
    let hunk = chasm_model::Hunk {
        old_start: 1,
        new_start: 1,
        lines: lines.to_vec(),
    };
    let patch = FilePatch::Hunks {
        hunks: vec![hunk],
        within: Vec::new(),
        truncated: false,
        ends: None,
    };
    let body = Ok(FetchBody::ChangedFile { patch });
    answer(view, req.expect("its patch asked for"), body, cx);
}

/// 200 added lines, every third one a `}`.
fn lines(name: &str) -> Vec<String> {
    (0..200)
        .map(|i| match i % 3 {
            0 => "+}".to_owned(),
            _ => format!("+{name} {i}"),
        })
        .collect()
}

/// Every patch asked for answered with its file's [`lines`].
fn read_all(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    while let Some(path) = asked_paths(view, cx).first().cloned() {
        patched_at(view, &path, &lines(&path), cx);
        cx.run_until_parked();
    }
}

/// `paths` in one scroll, with row `row` of `path` at the top.
fn reading_at<'a>(
    paths: &[&str],
    path: &str,
    row: usize,
    cx: &'a mut TestAppContext,
) -> (Entity<ChangesView>, &'a mut VisualTestContext) {
    let (view, cx) = tree_panel(paths, cx);
    view.update(cx, |view, cx| {
        view.set_all_files(true, cx);
        let index = view.files().iter().position(|f| f.path == path).unwrap();
        view.select(index, cx);
    });
    read_all(&view, cx);
    view.update(cx, |view, cx| {
        let index = view.files().iter().position(|f| f.path == path).unwrap();
        let at = view.item_of(index, path, row).expect("its row");
        view.jump(ListOffset {
            item_ix: at,
            offset_in_item: px(4.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    (view, cx)
}

/// The text lines in view under the header held at the top, and where
/// each is.
fn in_view(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(String, f32)> {
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let view_at = view.list.viewport_bounds();
        (view.items.iter().enumerate())
            .filter_map(|(ix, item)| {
                let Item::Row(f, row) = *item else {
                    return None;
                };
                let at = view.list.bounds_for_item(ix)?;
                let path = &view.files()[f].path;
                let Some(Patch::Ready { prepared, .. }) = view.patches.get(path) else {
                    return None;
                };
                (at.bottom() - view_at.top() > view.cover && at.top() < view_at.bottom()).then(
                    || {
                        let text = format!("{path}: {}", prepared.text(row).unwrap());
                        (text, f32::from(at.top() - view_at.top()))
                    },
                )
            })
            .collect()
    })
}

#[track_caller]
fn assert_still(before: &(String, f32), now: &[(String, f32)]) {
    assert!(
        (now.iter()).any(|(text, at)| *text == before.0 && (at - before.1).abs() < 0.5),
        "{before:?} moved: {:?}",
        &now[..now.len().min(6)]
    );
}

/// The same lines are in view at the same heights, but for those at the
/// end: the list of files takes more of the panel as files come.
#[track_caller]
fn assert_same(before: &[(String, f32)], now: &[(String, f32)]) {
    let both = before.len().min(now.len());
    assert!(both > 20);
    assert_eq!(before[..both], now[..both]);
}

fn read_again(view: &Entity<ChangesView>, paths: &[&str], cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(view, paths, cx);
}

#[gpui::test]
fn files_added_above_leave_the_line_read_in_place(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["b.txt", "d.txt"], "d.txt", 100, cx);
    let before = in_view(&view, cx);
    read_again(&view, &["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"], cx);
    assert_same(&before, &in_view(&view, cx));
    read_all(&view, cx);
    assert_same(&before, &in_view(&view, cx));
    // And as they go again.
    read_again(&view, &["d.txt"], cx);
    assert_same(&before, &in_view(&view, cx));
    assert_relisted(&view, cx);
}

#[gpui::test]
fn lines_added_above_in_its_file_leave_the_line_read_in_place(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt", "b.txt"], "b.txt", 99, cx);
    let before = in_view(&view, cx);
    // A `}` among many: its number and its row say another one.
    assert_eq!(before[0].0.split(": ").next(), Some("b.txt"));
    let mut now = lines("b.txt");
    now.splice(0..0, (0..7).map(|i| format!("+new {i}")));
    now.splice(60..60, ["+}".to_owned(), "+}".to_owned()]);
    now.push("+at the end".into());
    read_again(&view, &["a.txt", "b.txt"], cx);
    patched_at(&view, "b.txt", &now, cx);
    assert_eq!(in_view(&view, cx), before);
}

#[gpui::test]
fn another_file_changing_leaves_the_line_read_in_place(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt", "b.txt"], "a.txt", 185, cx);
    let before = in_view(&view, cx);
    let mut now = lines("b.txt");
    now.insert(0, "+first".into());
    read_again(&view, &["a.txt", "b.txt"], cx);
    patched_at(&view, "b.txt", &now, cx);
    assert_still(&before[0], &in_view(&view, cx));
}

/// Two patches in before a frame, the first of the file whose last line
/// is under the header held at the top.
#[gpui::test]
fn patches_read_between_frames_leave_the_line_in_place(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt", "b.txt"], "a.txt", 199, cx);
    let before = in_view(&view, cx);
    assert_eq!(before[0].0, "b.txt: }");
    read_again(&view, &["a.txt", "b.txt"], cx);
    let mut now = lines("b.txt");
    now.splice(0..0, ["+new".to_owned(), "+}".into(), "+newer".into()]);
    view.update(cx, |view, cx| {
        for (path, lines) in [("a.txt", lines("a.txt")), ("b.txt", now)] {
            let req = (view.asked.iter())
                .find(|a| matches!(&a.what, FetchReq::ChangedFile { path: p, .. } if p == path))
                .map(|a| a.id)
                .expect("its patch asked for");
            let hunk = chasm_model::Hunk {
                old_start: 1,
                new_start: 1,
                lines,
            };
            let patch = FilePatch::Hunks {
                hunks: vec![hunk],
                within: Vec::new(),
                truncated: false,
                ends: None,
            };
            let body = Ok(FetchBody::ChangedFile { patch });
            view.fetched(&Fetched { req, body }, cx);
        }
    });
    // The end of the line now above it shows under the header.
    let now = in_view(&view, cx);
    assert_eq!(now[1..], before[..now.len() - 1]);
}

#[gpui::test]
fn a_line_gone_leaves_those_under_it_in_place(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt"], "a.txt", 100, cx);
    let before = in_view(&view, cx);
    let mut now = lines("a.txt");
    // From far above the top down to the fifth line in view.
    let fifth = before[5].0.split_once(": ").unwrap().1;
    let end = now.iter().position(|l| l[1..] == *fifth);
    let end = end.expect("a line with its own text");
    now.drain(40..end);
    read_again(&view, &["a.txt"], cx);
    patched_at(&view, "a.txt", &now, cx);
    assert_still(&before[5], &in_view(&view, cx));

    // Everything in view gone: the nearest line left takes the top.
    let now: Vec<String> = now[..20].iter().chain(&now[110..]).cloned().collect();
    view.update(cx, |view, cx| {
        let at = view.item_of(0, "a.txt", 60).unwrap();
        view.jump(ListOffset {
            item_ix: at,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    read_again(&view, &["a.txt"], cx);
    let kept = now.len();
    patched_at(&view, "a.txt", &now, cx);
    let shown = in_view(&view, cx);
    assert!(kept < 60 && !shown.is_empty());
}

#[gpui::test]
fn the_file_read_going_shows_the_next_one(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt", "b.txt", "c.txt"], "b.txt", 60, cx);
    read_again(&view, &["a.txt", "c.txt"], cx);
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(at_top(view), (Some(Item::Header(1)), px(0.)));
        assert_eq!(view.files()[1].path, "c.txt");
    });
}

#[gpui::test]
fn one_file_alone_going_selects_the_next(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt", "c.txt"], cx);
    view.update(cx, |view, cx| view.select(1, cx));
    read_all(&view, cx);
    read_again(&view, &["a.txt", "c.txt"], cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.selected_file().map(|f| f.path.as_str()), Some("c.txt"));
        assert_eq!(at_top(view), (Some(Item::Header(1)), px(0.)));
    });
}

#[gpui::test]
fn a_renamed_file_is_read_on_under_its_new_path(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt", "b.txt"], "b.txt", 100, cx);
    let before = in_view(&view, cx);
    view.update(cx, |view, cx| view.refresh(cx));
    let file = |path: &str, old: Option<&str>| ChangedFile {
        path: path.into(),
        old_path: old.map(str::to_owned),
        status: 'M',
        lines: Some((1, 1)),
        whitespace_only: false,
    };
    let changes = Changes {
        files: vec![file("a.txt", None), file("moved.txt", Some("b.txt"))],
        live: true,
        ..Changes::default()
    };
    let req = listing(&view, cx).unwrap();
    answer(&view, req, Ok(FetchBody::Changes { changes }), cx);
    let now = in_view(&view, cx);
    let line = before[0].0.replace("b.txt: ", "moved.txt: ");
    assert_still(&(line, before[0].1), &now);
}

/// Side by side, wrapped, with a comment above and one in view.
#[gpui::test]
fn side_by_side_and_comments_keep_the_line_too(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt"], "a.txt", 100, cx);
    write(&view, 50, "above", cx);
    view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
    view.update(cx, |view, cx| view.set_split(true, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(1000.)));
    cx.run_until_parked();
    let top = |view: &ChangesView| {
        let at = view.list.logical_scroll_top();
        let Some(Item::Pair(_, k)) = view.items.get(at.item_ix).copied() else {
            panic!("not a pair: {:?}", view.items.get(at.item_ix));
        };
        let row = view.pairs["a.txt"][k].new.unwrap();
        let Some(Patch::Ready { prepared, .. }) = view.patches.get("a.txt") else {
            unreachable!()
        };
        (prepared.text(row).unwrap().to_owned(), at.offset_in_item)
    };
    view.read_with(cx, |view, _| assert!(view.split_on));
    let before = view.read_with(cx, |view, _| top(view));
    let mut now = lines("a.txt");
    now.splice(10..10, ["-gone".to_owned(), "+new".into(), "+newer".into()]);
    read_again(&view, &["a.txt"], cx);
    patched_at(&view, "a.txt", &now, cx);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| top(view)), before);
}

/// Lines alike share a row side by side. A comment on one is under that row,
/// and the line at the top stays there as side by side turns on and off.
#[gpui::test]
fn a_line_beside_the_one_like_it_keeps_its_comment_and_its_place(cx: &mut TestAppContext) {
    let (view, cx) = reading_at(&["a.txt"], "a.txt", 100, cx);
    let mut now: Vec<String> = (0..60).map(|i| format!(" above {i}")).collect();
    now.extend(["-wait(limit, 30);", "-the end"].map(str::to_owned));
    now.extend(["+one", "+two", "+three", "+wait(limit, 60);", "+last"].map(str::to_owned));
    now.extend((0..60).map(|i| format!(" below {i}")));
    read_again(&view, &["a.txt"], cx);
    patched_at(&view, "a.txt", &now, cx);
    write(&view, 60, "why 30?", cx);
    view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
    cx.run_until_parked();
    view.update(cx, |view, _| {
        let at = view.item_of(0, "a.txt", 65).unwrap();
        view.jump(ListOffset {
            item_ix: at,
            offset_in_item: px(4.),
        });
        view.split_on = true;
        view.relist();
        let row = view.item_of(0, "a.txt", 65).unwrap();
        assert_eq!(view.item_of(0, "a.txt", 60), Some(row));
        assert!(matches!(view.items[row + 1], Item::Card(..)));
        let top = view.list.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (row, px(4.)));

        view.split_on = false;
        view.relist();
        let top = view.list.logical_scroll_top();
        assert_eq!(Some(top.item_ix), view.item_of(0, "a.txt", 65));
    });
}

/// The file clicked near the end can't reach the top. It stays marked as
/// the changes are read again around it, and is the one opened.
#[gpui::test]
fn a_clicked_file_at_the_end_stays_marked_and_is_the_one_opened(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt", "c.txt"], cx);
    view.update(cx, |view, cx| view.set_all_files(true, cx));
    patched_at(&view, "a.txt", &lines("a.txt"), cx);
    view.update(cx, |view, cx| view.select(2, cx));
    cx.run_until_parked();
    while let Some(path) = asked_paths(&view, cx).first().cloned() {
        patched_at(&view, &path, &["+one".into()], cx);
        cx.run_until_parked();
    }
    let marked = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let opened = view.file_in_view().unwrap();
            (
                view.files()[view.current().unwrap()].path.clone(),
                opened.0.to_string_lossy().into_owned(),
                opened.1,
            )
        })
    };
    let c = ("c.txt".to_owned(), "/w/c.txt".to_owned(), Some(1));
    view.read_with(cx, |view, _| {
        assert_ne!(
            at_top(view).0.map(Item::file),
            Some(2),
            "it can't reach the top"
        );
    });
    assert_eq!(marked(cx), c);
    read_again(&view, &["0.txt", "a.txt", "b.txt", "c.txt"], cx);
    assert_eq!(marked(cx), c);
    // Until the reader scrolls.
    let at = view.read_with(cx, |view, _| view.list.viewport_bounds().center());
    cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(200.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert_ne!(marked(cx).0, "c.txt");
}
