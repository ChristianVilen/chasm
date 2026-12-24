//! Opening a changed file whole from the diff, and going back to the diff
//! where it was left.
//!
//! The diff and the diff of a file shown alone draw in one list, so the
//! list says nothing of the diff once a file is over it. What was in view
//! is noted as the file opens ([`Behind`]) and put back as it goes.

use super::reading::Reading;
use super::*;
use crate::icons::{Icon, icon};

/// The key that opens a file whole, as it is shown.
pub(crate) const WHOLE_KEY: &str = "O";

/// The diff as it was when a file went over it.
pub(super) struct Behind {
    scope: ChangeScope,
    reading: Reading,
    /// The file selected and the one marked in the list, by path.
    selected: Option<String>,
    went_to: Option<String>,
    scroll_x: Pixels,
    /// The file at the top and its first line in view, as numbered in the
    /// file now.
    line: Option<(String, u32)>,
    /// The file was opened from the diff, so Esc goes back to it.
    pub from_diff: bool,
}

impl Behind {
    /// Follows the files `renamed`, from their old paths to their new.
    pub(super) fn rename(&mut self, renamed: &HashMap<String, String>) {
        self.reading.rename(renamed);
        let line = self.line.as_mut().map(|(path, _)| path);
        for path in [self.selected.as_mut(), self.went_to.as_mut(), line]
            .into_iter()
            .flatten()
        {
            if let Some(new) = renamed.get(path) {
                *path = new.clone();
            }
        }
    }
}

impl ChangesView {
    /// Notes the diff as it is, before a file goes over it.
    pub(super) fn note_behind(&mut self) {
        let path = |index: Option<usize>| Some(self.files().get(index?)?.path.clone());
        let live = matches!(&self.listing, Listing::Ready(changes) if changes.live);
        let line = (self.file_in_view().filter(|_| live))
            .and_then(|(_, line, _)| Some((path(self.current())?, line?)));
        self.behind = self.reading().map(|reading| Behind {
            scope: self.scope.clone(),
            reading,
            selected: path(self.selected),
            went_to: path(self.went_to),
            scroll_x: self.scroll_x,
            line,
            from_diff: false,
        });
    }

    /// Lists the diff again as it was before a file went over it; false if
    /// nothing was noted of the changes it shows now.
    pub(super) fn uncover(&mut self) -> bool {
        let Some(behind) = self.behind.take().filter(|b| b.scope == self.scope) else {
            return false;
        };
        let at = |path: Option<String>| {
            path.and_then(|path| self.files().iter().position(|f| f.path == path))
        };
        let (selected, went_to) = (at(behind.selected), at(behind.went_to));
        self.selected = selected.or(self.selected);
        self.went_to = went_to;
        self.scroll_x = behind.scroll_x;
        self.relist();
        self.resume(Some(behind.reading), None);
        true
    }

    /// Follows the lines noted of the file at `path`, whose patch was read
    /// again, `rows` being where each row of the one before is.
    pub(super) fn follow_behind(&mut self, path: &str, rows: &[Option<usize>]) {
        if let Some(behind) = (self.behind.as_mut()).filter(|b| b.scope == self.scope) {
            behind.reading.follow(path, rows);
        }
    }

    /// The line of the file shown that the diff it was opened from was at,
    /// until the file is scrolled.
    pub(super) fn line_left(&self) -> Option<u32> {
        let viewing = self.whole().filter(|v| v.line.is_none())?;
        let behind = self.behind.as_ref().filter(|b| b.from_diff)?;
        let (path, line) = behind.line.as_ref()?;
        let top = self.shown_list().logical_scroll_top();
        let still = top.item_ix == 0 && top.offset_in_item <= px(0.);
        (still && *path == viewing.path).then_some(*line)
    }

    /// What opening the file at `index` whole does, or none if it can't
    /// be: it is deleted, or a file is over the diff already. The file
    /// opened is the one in the worktree, which the changes of a commit or
    /// of an earlier turn don't end at.
    pub(super) fn whole_label(&self, index: usize) -> Option<&'static str> {
        let Listing::Ready(changes) = &self.listing else {
            return None;
        };
        let file =
            (changes.files.get(index)).filter(|f| f.status != 'D' && self.viewing.is_none())?;
        let absolute = std::path::Path::new(&self.worktree.as_ref()?.path).join(&file.path);
        let rendered = rendered::is_markdown(&absolute) && !self.sources.contains(&absolute);
        Some(match (rendered, changes.live) {
            (true, true) => "Show rendered",
            (true, false) => "Show rendered, as it is now",
            (false, true) => "Open whole file",
            (false, false) => "Open whole file, as it is now",
        })
    }

    /// Opens the file at `index` of the listing whole, over the diff. The
    /// panel takes the keys, which the diff may have had.
    pub(super) fn open_whole(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.whole_label(index).is_none() {
            return;
        }
        let path = self.files()[index].path.clone();
        self.open_file(path, None, cx);
        if let Some(behind) = &mut self.behind {
            behind.from_diff = true;
        }
        window.focus(&self.focus, cx);
    }

    /// Goes back to the diff from the file over it, which may have had the
    /// keys.
    pub(super) fn close_whole(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_changes(cx);
        window.focus(&self.focus, cx);
    }

    /// Opens the file whose menu was opened as `file` whole, if its
    /// worktree's changes still show it.
    pub fn open_target_whole(
        &mut self,
        file: &FileTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here =
            (self.worktree.as_ref()).is_some_and(|w| w.path.trim_end_matches('/') == file.root);
        let index = self.files().iter().position(|f| f.path == file.path);
        if let Some(index) = index.filter(|_| here) {
            self.open_whole(index, window, cx);
        }
    }

    /// The button on the header of the file at `index` that opens it
    /// whole, shown while the pointer is on the header's `group`.
    pub(super) fn open_whole_button(
        &self,
        place: &str,
        index: usize,
        group: &SharedString,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let label = self.whole_label(index)?;
        let id = format!("changes-open-{place}-{index}");
        let own: SharedString = format!("{group}-open").into();
        let button = div()
            .id(gpui::ElementId::Name(id.clone().into()))
            .debug_selector(|| id.clone())
            .relative()
            .group(own.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(style::r(18.))
            .rounded(style::radius::R4)
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .tooltip_beside(move |_, cx| crate::tooltip::keyed(label, Some(WHOLE_KEY), cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not a click on the header, which folds the file.
                cx.stop_propagation();
                this.open_whole(index, window, cx);
            }))
            .child(
                icon(Icon::Doc, style::icon::I11)
                    .text_color(style::faint())
                    .group_hover(own, |s| s.text_color(style::text())),
            )
            .children(crate::dev_control::maybe_target(|| id.clone()));
        Some(Hover::revealed(button, group).into_any_element())
    }
}
