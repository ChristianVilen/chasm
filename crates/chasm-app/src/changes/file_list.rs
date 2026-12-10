//! The file list beside the diff: the tree of changed files and a row of it.

use super::*;

impl ChangesView {
    pub(super) fn file_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let changes = match &self.listing {
            Listing::Loading => return message("Reading the changes…"),
            Listing::Failed(why) => return message(why),
            Listing::Ready(changes) => changes,
        };
        if let Some(why) = &changes.unavailable {
            return message(&format!("This turn's changes can't be shown: {why}."));
        }
        if changes.files.is_empty() {
            return message("No changes.");
        }
        if !self.tree_open {
            return div().into_any_element();
        }
        let count = self.rows.len();
        div()
            .flex()
            .flex_col()
            .max_h(relative(0.32))
            .py(style::space::S4)
            .border_b_1()
            .border_color(style::border())
            .child(
                uniform_list(
                    "changes-files",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|i| this.tree_row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.tree_scroll)
                .h(style::r(22. * count.min(12) as f32)),
            )
            .child(chasm_ui::scroll_edges::scroll_edges(&self.tree_scroll))
            .when(self.hide_tests, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S6)
                        .h(style::height::H24)
                        .px(style::space::S12)
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(format!(
                            "{} hidden",
                            plural(self.tests(), "test file", "test files")
                        ))
                        .child(
                            div()
                                .id("changes-show-tests")
                                .text_color(style::accent())
                                .cursor_pointer()
                                .hover(|d| d.underline())
                                .on_click(cx.listener(|this, _, _, cx| this.set_tests(false, cx)))
                                .child("Show"),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn tree_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let indent = |depth: usize| px(12. + 14. * depth as f32);
        let base = div()
            .id(("changes-row", i))
            .w_full()
            .h(style::r(22.))
            .flex()
            .items_center()
            .gap(style::space::S6)
            .pr(style::space::S12)
            .ty(style::ty::LABEL)
            .whitespace_nowrap();
        match &self.rows[i] {
            TreeRow::Dir { name, depth } => base
                .pl(indent(*depth))
                .text_color(style::muted())
                .child(format!("{name}/"))
                .into_any_element(),
            TreeRow::File { index, depth } => {
                let index = *index;
                let file = &self.files()[index];
                let on = self.viewing.is_none() && self.current() == Some(index);
                let commented = self.comments_on(&file.path).count();
                let whitespace_only = self.ignore_whitespace && file.whitespace_only;
                let color = status_color(file.status);
                let letter = file.status.to_string();
                let name = match &file.old_path {
                    Some(old) => format!("{} ← {}", basename(&file.path), old),
                    None => basename(&file.path).to_owned(),
                };
                base.pl(indent(*depth))
                    .cursor_pointer()
                    .when(on, |d| d.bg(style::sel()))
                    .when(!on, |d| d.hover(|d| d.bg(style::hover())))
                    .child(
                        div()
                            .w(style::r(10.))
                            .ty(style::ty::CAPTION)
                            .text_color(color)
                            .child(letter),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(match (whitespace_only, on) {
                                (true, _) => style::faint(),
                                (false, true) => style::strong(),
                                (false, false) => style::text(),
                            })
                            .child(name),
                    )
                    .when(commented > 0, |d| {
                        d.child(
                            div()
                                .ty(style::ty::CAPTION)
                                .text_color(style::accent())
                                .child(format!("● {commented}")),
                        )
                    })
                    .when(whitespace_only, |d| {
                        d.child(
                            div()
                                .ty(style::ty::CAPTION)
                                .text_color(style::faint())
                                .child("whitespace only"),
                        )
                    })
                    .when(!whitespace_only, |d| d.children(file.lines.map(counts)))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
                    .into_any_element()
            }
        }
    }
}
