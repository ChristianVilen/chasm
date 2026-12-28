//! The line read stays where it is on screen as what is around it changes.

use super::*;

/// Answers the patch asked for of `path` with `lines` from line 1.
fn patched_at(
    view: &Entity<ChangesView>,
    path: &str,
    lines: &[String],
    cx: &mut VisualTestContext,
) {
    cx.run_until_parked_with_frame();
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
        ids: Default::default(),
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
    cx.run_until_parked_with_frame();
    while let Some(path) = asked_paths(view, cx).first().cloned() {
        patched_at(view, &path, &lines(&path), cx);
        cx.run_until_parked_with_frame();
    }
}

/// `paths` in one scroll, with row `row` of `path` at the top.
fn reading_at(
    paths: &[&str],
    path: &str,
    row: usize,
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, VisualTestContext) {
    let (view, mut window_cx) = tree_panel(paths, cx);
    let cx = &mut window_cx;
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
    cx.run_until_parked_with_frame();
    (view, window_cx)
}

/// The text lines in view under the header held at the top, and where
/// each is.
fn in_view(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(String, f32)> {
    cx.run_until_parked_with_frame();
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
    let (view, mut cx) = reading_at(&["b.txt", "d.txt"], "d.txt", 100, cx);
    let cx = &mut cx;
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
    let (view, mut cx) = reading_at(&["a.txt", "b.txt"], "b.txt", 99, cx);
    let cx = &mut cx;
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
