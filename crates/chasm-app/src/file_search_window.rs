//! The window that searches the text of the files of the worktree in view.
//!
//! It searches the files the file picker lists ([`crate::files`]) as the
//! query, its options or the paths it is limited to change, each search
//! stopping the one before ([`crate::text_search`]). The lines found are
//! listed under their files as they come, in the files' order, and those
//! around the highlighted one show under the list. What an earlier search
//! found stays until the next finds something or ends.
//!
//! A line is looked up again as it is chosen: if its file changed, it opens
//! where the line is now, or says that the line is gone.

use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chasm_editor::{Editor, EditorEvent};
use chasm_protocol::ProjectId;
use chasm_ui::find_bar;
use chasm_ui::inline_text::InlineText;
use chasm_ui::selectable::{self, FoundRanges, Key, Pos, Select, TextSelection};
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, ScrollStrategy, SharedString, Subscription, Task,
    UniformListScrollHandle, Window, actions, div, prelude::*, px, uniform_list,
};

use crate::chat::diff::{Hunk, Prepared, Sign};
use crate::chooser::{self, Complete, Confirm, ConfirmOther, Dismiss, Next, Previous, key_hint};
use crate::file_picker::EditFile;
use crate::files::{FileIndex, Paths};
use crate::fmt::thousands;
use crate::icons::{Icon, icon};
use crate::prefix::Cmd;
use crate::style;
use crate::style::Typed as _;
use crate::text_search::{self, Ended, Found, LIMIT, Now, Options, Pattern, Within};

const KEY_CONTEXT: &str = "Chooser FileSearch";

/// Where [`EditFile`] and the options' keys are bound.
pub const CONTEXTS: [&str; 2] = ["FileSearch", "FileSearch > Editor"];

/// The pause in typing after which a search starts.
const DEBOUNCE: Duration = Duration::from_millis(60);

/// How long a search runs before the window says so.
const SLOW: Duration = Duration::from_millis(300);

/// The panel's width when the window has room, in rems.
const WIDTH: f32 = 960.;

/// Below this panel width the footer names fewer keys, in rems.
const NARROW_BELOW: f32 = 620.;

/// How far down the window the panel is, of its height.
const TOP: f32 = 0.13;

/// How tall a line of the list is, and one of the preview.
const ROW: f32 = 26.;
const PREVIEW_ROW: f32 = 18.;

/// The heights of the paths' field and of the line under it.
const PATHS: f32 = 36.;
const STATUS: f32 = 28.;

/// The most the list and the preview take together.
const BODY: f32 = 620.;

/// With less room than this, there is no preview.
const PREVIEW_ABOVE: f32 = 260.;

const WORD: &str = chasm_editor::by_platform!("alt-cmd-w", "alt-w");

actions!(file_search, [ToggleWord]);

/// After the editor's bindings, so these win in its fields.
pub fn init(cx: &mut App) {
    use chasm_terminal_view::{CASE_KEY, REGEX_KEY, ToggleCase, ToggleRegex};
    for ctx in CONTEXTS {
        cx.bind_keys([
            KeyBinding::new(CASE_KEY, ToggleCase, Some(ctx)),
            KeyBinding::new(WORD, ToggleWord, Some(ctx)),
            KeyBinding::new(REGEX_KEY, ToggleRegex, Some(ctx)),
            KeyBinding::new("shift-tab", Complete, Some(ctx)),
        ]);
    }
}

/// The last search, there when the window opens again.
#[derive(Clone, Debug, Default)]
pub struct Last {
    pub query: String,
    pub paths: String,
    pub options: Options,
    /// The project whose files were searched, which `paths` are of.
    project: Option<ProjectId>,
    /// The line highlighted: the folder searched, the file and the line.
    chosen: Option<(PathBuf, String, u32)>,
}

impl Last {
    /// Searches `project` next, where the paths of another mean nothing.
    pub fn look_in(&mut self, project: &ProjectId) {
        if self.project.as_ref() != Some(project) {
            self.project = Some(project.clone());
            self.paths.clear();
        }
    }

    /// Looks for `text`, selected somewhere, instead: its one line, or
    /// nothing else if it has more.
    pub fn look_for(&mut self, text: &str) {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let (Some(line), None) = (lines.next(), lines.next()) else {
            return;
        };
        self.query = match self.options.regex {
            true => regex_syntax::escape(line),
            false => line.to_owned(),
        };
        self.chosen = None;
    }
}

/// What ended the window, with the key that did, if it is still down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileSearchEvent {
    Chose {
        /// Relative to the folder searched.
        path: String,
        line: u32,
        /// The file changed and the line found is no longer in it.
        gone: bool,
        /// In the editor rather than the viewer.
        edit: bool,
        key: Option<String>,
    },
    Dismissed(Option<String>),
}

/// A line of the list, by index in what was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    File(usize),
    Line(usize, usize),
}

/// A search running, stopped for good once dropped.
struct Running {
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum Message {
    Found(Vec<Found>),
    /// The search ended, and whether not every file was listed.
    Ended(Ended, bool),
}

/// The lines around the highlighted one, or why there are none.
struct Preview {
    path: String,
    code: Result<Prepared, &'static str>,
    /// The line highlighted, by index.
    at: usize,
}

pub struct FileSearch {
    root: PathBuf,
    last: Rc<RefCell<Last>>,
    query: Entity<Editor>,
    paths: Entity<Editor>,
    options: Options,
    files: Option<Paths>,
    /// What `found` was found with.
    pattern: Option<Pattern>,
    found: Vec<Found>,
    items: Vec<Item>,
    lines: usize,
    running: Option<Running>,
    /// `found` is what the search asked for last found, so far or in all.
    fresh: bool,
    /// The search has run for [`SLOW`].
    slow: bool,
    ended: Option<(Ended, bool)>,
    /// Why there is nothing to search with.
    error: Option<String>,
    /// The highlighted line, by index in `items`.
    selected: usize,
    /// The line to highlight once it is found.
    keep: Option<(String, u32)>,
    /// A choice made before a line was found: whether in the editor.
    pending: Option<bool>,
    /// The key that chose, until it is let go of.
    down: Option<String>,
    choosing: Option<Task<()>>,
    preview: Option<Preview>,
    reading: Option<Task<()>>,
    /// Over the preview's code, a line's at its index.
    selection: Entity<TextSelection>,
    /// The lines the preview has room for, as drawn last.
    room: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<FileSearchEvent> for FileSearch {}

impl Focusable for FileSearch {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FileSearch {
    /// Searches the folder at `root` for what `last` holds, which follows
    /// what is searched for.
    pub fn new(
        root: PathBuf,
        last: Rc<RefCell<Last>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let start = last.borrow().clone();
        let query =
            cx.new(|cx| chasm_ui::theme::editor(&start.query, |_| chooser::query_style(), cx));
        let paths =
            cx.new(|cx| chasm_ui::theme::editor(&start.paths, |_| find_bar::query_style(), cx));
        paths.update(cx, |e, _| {
            e.sync_placeholder("Only in these paths…  src, *.rs, !tests")
        });
        let edits = [&query, &paths].map(|field| {
            cx.subscribe(field, |this: &mut Self, _, event, cx| {
                if matches!(event, EditorEvent::Edited) {
                    this.keep = None;
                    this.search(DEBOUNCE, cx);
                }
            })
        });
        query.update(cx, |e, cx| e.focus_and_select_all(window, cx));
        let index = FileIndex::global(cx);
        let read = cx.observe(&index, |this, _, cx| this.files_changed(cx));
        let selection = cx.new(|cx| {
            let mut selection = TextSelection::new(cx);
            let (found, current) = find_bar::found_colors();
            selection.set_found_colors(found, current);
            selection
        });
        let selected = cx.observe(&selection, |_, _, cx| cx.notify());
        let [edits_query, edits_paths] = edits;
        let keep = (start.chosen)
            .filter(|(at, ..)| *at == root)
            .map(|(_, path, line)| (path, line));
        let files = index.update(cx, |index, cx| index.citations(&root, cx));
        let mut this = Self {
            root,
            last,
            query,
            paths,
            options: start.options,
            files,
            pattern: None,
            found: Vec::new(),
            items: Vec::new(),
            lines: 0,
            running: None,
            fresh: false,
            slow: false,
            ended: None,
            error: None,
            selected: 0,
            keep,
            pending: None,
            down: None,
            choosing: None,
            preview: None,
            reading: None,
            selection,
            room: 11,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: [edits_query, edits_paths, read, selected],
        };
        this.search(Duration::ZERO, cx);
        this
    }

    /// Searches again once the files listed changed, staying at the line
    /// highlighted.
    fn files_changed(&mut self, cx: &mut Context<Self>) {
        let files = FileIndex::global(cx).update(cx, |index, cx| index.citations(&self.root, cx));
        let same = match (&files, &self.files) {
            (Some(new), Some(old)) => Arc::ptr_eq(new, old),
            (None, _) => true,
            (Some(_), None) => false,
        };
        if same {
            return;
        }
        self.files = files;
        if self.fresh {
            self.keep = self.chosen();
        }
        let slow = self.slow && self.running.is_some();
        self.search(Duration::ZERO, cx);
        self.slow = slow;
    }

    /// The lines listed, as `path:number`.
    #[cfg(test)]
    pub fn listed(&self) -> Vec<String> {
        (self.found.iter())
            .flat_map(|f| f.lines.iter().map(|l| format!("{}:{}", f.path, l.number)))
            .collect()
    }

    /// The highlighted file and line.
    fn chosen(&self) -> Option<(String, u32)> {
        let (file, line) = self.highlighted()?;
        Some((file.path.clone(), line.number))
    }

    fn highlighted(&self) -> Option<(&Found, &text_search::Line)> {
        match *self.items.get(self.selected)? {
            Item::Line(file, line) => {
                let file = &self.found[file];
                Some((file, &file.lines[line]))
            }
            Item::File(_) => None,
        }
    }

    fn clear(&mut self) {
        self.found.clear();
        self.items.clear();
        self.lines = 0;
        self.selected = 0;
        self.preview = None;
        self.reading = None;
    }

    /// Stops the search running and searches for what the fields hold
    /// after `pause`.
    fn search(&mut self, pause: Duration, cx: &mut Context<Self>) {
        self.running = None;
        (self.fresh, self.slow, self.pending) = (false, false, None);
        self.error = None;
        let (query, paths) = (
            self.query.read(cx).text().to_owned(),
            self.paths.read(cx).text().to_owned(),
        );
        {
            let mut last = self.last.borrow_mut();
            last.query.clone_from(&query);
            last.paths.clone_from(&paths);
            last.options = self.options;
        }
        cx.notify();
        if query.is_empty() {
            self.ended = None;
            return self.clear();
        }
        let read = Pattern::new(&query, self.options)
            .map_err(|why| format!("Not a regular expression: {why}."))
            .and_then(|pattern| match Within::new(&paths) {
                Ok(within) => Ok((pattern, within)),
                Err(why) => Err(format!("Not a path pattern: {why}.")),
            });
        let (pattern, within) = match read {
            Ok(read) => read,
            Err(why) => {
                self.error = Some(why);
                self.ended = None;
                return self.clear();
            }
        };
        // Asked for here too, so a list gone stale is read again.
        let index = FileIndex::global(cx);
        index.update(cx, |index, cx| index.citations(&self.root, cx));
        let stop = Arc::new(AtomicBool::new(false));
        let Some(files) = self.files.clone() else {
            // Searched once they are listed.
            let task = Self::slow_after(cx);
            self.running = Some(Running { stop, _task: task });
            return;
        };
        let (send, receive) = async_channel::unbounded();
        let (root, stopped, matcher) = (self.root.clone(), stop.clone(), pattern.clone());
        let task = cx.spawn(async move |this, cx| {
            if !pause.is_zero() {
                cx.background_executor().timer(pause).await;
            }
            let Ok(slow) = this.update(cx, |_, cx| Self::slow_after(cx)) else {
                return;
            };
            let searching = cx.background_spawn(async move {
                let all: Vec<&str> = files.iter().filter(|p| !p.ends_with('/')).collect();
                let found = |found| {
                    let _ = send.try_send(Message::Found(found));
                };
                let ended = text_search::search(&root, &all, &matcher, &within, &stopped, found);
                let _ = send.try_send(Message::Ended(ended, all.len() >= crate::files::CAP));
            });
            while let Ok(message) = receive.recv().await {
                let mut messages = vec![message];
                while let Ok(more) = receive.try_recv() {
                    messages.push(more);
                }
                let told = this.update(cx, |this, cx| {
                    for message in messages {
                        this.told(message, &pattern, cx);
                    }
                });
                if told.is_err() {
                    break;
                }
            }
            drop(slow);
            searching.await;
        });
        self.running = Some(Running { stop, _task: task });
    }

    /// Tells that the search is slow once it has run for [`SLOW`].
    fn slow_after(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            let _ = this.update(cx, |this, cx| {
                this.slow = true;
                cx.notify();
            });
        })
    }

    /// Takes what the search running found, or how it ended.
    fn told(&mut self, message: Message, pattern: &Pattern, cx: &mut Context<Self>) {
        if !self.fresh {
            self.fresh = true;
            self.ended = None;
            self.pattern = Some(pattern.clone());
            let shown = self.preview.take();
            self.clear();
            // Kept until the next is read, but not over an empty list.
            self.preview = shown.filter(|_| matches!(message, Message::Found(_)));
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        match message {
            Message::Found(found) => {
                let first = self.items.is_empty();
                for file in found {
                    let at = self.found.len();
                    self.items.push(Item::File(at));
                    self.items
                        .extend((0..file.lines.len()).map(|line| Item::Line(at, line)));
                    self.lines += file.lines.len();
                    self.found.push(file);
                }
                let kept = (self.keep.as_ref()).and_then(|(path, number)| {
                    self.items.iter().position(|item| match *item {
                        Item::Line(file, line) => {
                            let file = &self.found[file];
                            file.path == *path && file.lines[line].number == *number
                        }
                        Item::File(_) => false,
                    })
                });
                match kept {
                    Some(at) => {
                        self.keep = None;
                        self.highlight(at, ScrollStrategy::Center, cx);
                    }
                    None if first => self.highlight(1, ScrollStrategy::Nearest, cx),
                    None => {}
                }
                if self.pending.is_some() && self.keep.is_none() {
                    self.choose_pending(cx);
                }
            }
            Message::Ended(ended, cut) => {
                self.ended = Some((ended, cut));
                self.keep = None;
                self.running = None;
                self.choose_pending(cx);
            }
        }
        cx.notify();
    }

    fn choose_pending(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.pending.take() {
            self.choose(edit, cx);
        }
    }

    /// Highlights the line at `at` of the list and reads those around it.
    fn highlight(&mut self, at: usize, scroll: ScrollStrategy, cx: &mut Context<Self>) {
        self.selected = at;
        // The first line comes into view with its file's name.
        let shown = if at == 1 { 0 } else { at };
        self.scroll.scroll_to_item(shown, scroll);
        self.last.borrow_mut().chosen =
            (self.chosen()).map(|(path, line)| (self.root.clone(), path, line));
        self.read_preview(cx);
        cx.notify();
    }

    fn read_preview(&mut self, cx: &mut Context<Self>) {
        let (Some((file, line)), Some(pattern)) = (self.highlighted(), self.pattern.clone()) else {
            return;
        };
        let (path, stamp, line) = (file.path.clone(), file.stamp, line.clone());
        let (at, room) = (self.root.join(&path), self.room);
        let context = cx.background_spawn(async move {
            let before = room.saturating_sub(1) / 2;
            text_search::context(&at, stamp, &line, &pattern, before, room - before - 1)
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let context = context.await;
            let _ = this.update(cx, |this, cx| this.show_preview(path, context, cx));
        }));
    }

    fn show_preview(
        &mut self,
        path: String,
        context: Result<text_search::Context, Now>,
        cx: &mut Context<Self>,
    ) {
        self.selection.update(cx, |s, cx| s.reset(cx));
        self.preview = Some(match context {
            Ok(context) => {
                let found: Vec<(Key, FoundRanges)> = (context.lines.iter().enumerate())
                    .filter(|(_, (_, hits))| !hits.is_empty())
                    .map(|(at, (text, hits))| ((at, 0), ranges(text, hits).into()))
                    .collect();
                let current = (found.iter())
                    .find(|((at, _), _)| *at == context.at)
                    .and_then(|(key, ranges)| {
                        Some(Pos {
                            key: *key,
                            offset: ranges.first()?.start,
                        })
                    });
                (self.selection).update(cx, |s, cx| s.set_found(found.into(), current, false, cx));
                let hunk = Hunk {
                    start: Some((context.first, context.first)),
                    lines: (context.lines.into_iter())
                        .map(|(text, _)| (Sign::Same, text))
                        .collect(),
                };
                Preview {
                    code: Ok(Prepared::capped(&path, &[hunk], usize::MAX)),
                    path,
                    at: context.at,
                }
            }
            Err(now) => Preview {
                path,
                code: Err(match now {
                    Now::NoFile => "This file is gone or can't be read.",
                    _ => "This file changed since the search, and the line found is gone.",
                }),
                at: 0,
            },
        });
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.items.len() as isize;
        if n == 0 {
            return;
        }
        self.keep = None;
        let mut at = self.selected as isize;
        loop {
            at = (at + by).rem_euclid(n);
            if matches!(self.items[at as usize], Item::Line(..)) {
                break;
            }
        }
        self.highlight(at as usize, ScrollStrategy::Nearest, cx);
    }

    /// Chooses the highlighted line, or the first the search running finds:
    /// never one an earlier search found.
    fn confirm(&mut self, edit: bool, key: &str, cx: &mut Context<Self>) {
        self.down = Some(key.to_owned());
        match self.fresh {
            true => self.choose(edit, cx),
            false => self.pending = Some(edit),
        }
    }

    /// Opens the highlighted line where it is now.
    fn choose(&mut self, edit: bool, cx: &mut Context<Self>) {
        let Some((file, line)) = self.highlighted() else {
            return;
        };
        let (path, stamp, line) = (file.path.clone(), file.stamp, line.clone());
        let (at, found_at) = (self.root.join(&path), line.number);
        let now = cx.background_spawn(async move { text_search::now(&at, stamp, &line) });
        self.choosing = Some(cx.spawn(async move |this, cx| {
            let now = now.await;
            let _ = this.update(cx, |this, cx| {
                let (line, gone) = match now {
                    Now::At(line) => (line, false),
                    Now::Gone => (found_at, true),
                    // The preview says why.
                    Now::NoFile => return this.read_preview(cx),
                };
                cx.emit(FileSearchEvent::Chose {
                    path,
                    line,
                    gone,
                    edit,
                    key: this.down.take(),
                });
            });
        }));
    }

    fn toggle(&mut self, option: impl Fn(&mut Options) -> &mut bool, cx: &mut Context<Self>) {
        let on = option(&mut self.options);
        *on = !*on;
        self.search(Duration::ZERO, cx);
    }

    /// Moves between the query and the paths.
    fn other_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.focus_handle(cx).is_focused(window);
        let to = if query { &self.paths } else { &self.query };
        to.update(cx, |e, cx| e.focus_and_select_all(window, cx));
        cx.notify();
    }

    /// What the line under the fields says.
    fn status(&self) -> Option<String> {
        let files = match self.found.len() {
            1 => "1 file".to_owned(),
            n => format!("{} files", thousands(n as u64)),
        };
        let lines = match self.lines {
            1 => "1 matching line".to_owned(),
            n => format!("{} matching lines", thousands(n as u64)),
        };
        if self.slow && self.running.is_some() {
            return Some(match self.fresh && self.lines > 0 {
                true => format!("Searching… {lines} in {files} so far"),
                false => "Searching…".to_owned(),
            });
        }
        let mut parts = Vec::new();
        match self.ended {
            Some((Ended { cut: true, .. }, _)) => parts.push(format!(
                "Only the first {} matching lines are listed, in {files}",
                thousands(LIMIT as u64)
            )),
            _ if self.lines > 0 => parts.push(format!("{lines} in {files}")),
            _ => {}
        }
        if let Some((ended, unlisted)) = self.ended {
            match ended.unread {
                0 => {}
                1 => parts.push("1 file couldn't be searched to its end".to_owned()),
                n => parts.push(format!(
                    "{} files couldn't be searched to their end",
                    thousands(n as u64)
                )),
            }
            if unlisted {
                let cap = thousands(crate::files::CAP as u64);
                parts.push(format!("only the first {cap} files were searched"));
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// What stands in for the list, and whether it is an error.
    fn note(&self, cx: &App) -> Option<(SharedString, bool)> {
        if let Some(why) = &self.error {
            return Some((why.clone().into(), true));
        }
        if self.query.read(cx).text().is_empty() {
            return Some((
                "Type to search the text of this worktree's files.".into(),
                false,
            ));
        }
        let limited = !self.paths.read(cx).text().trim().is_empty();
        (self.ended.is_some() && self.items.is_empty()).then(|| {
            let text = match limited {
                true => "No line matches in these paths.",
                false => "No line matches.",
            };
            (text.into(), false)
        })
    }

    fn item(&self, at: usize, cx: &Context<Self>) -> AnyElement {
        let base = style::ty::CAPTION.code();
        let row = div().w_full().h(style::r(ROW)).flex().items_center();
        let (file, line) = match self.items[at] {
            Item::Line(file, line) => (file, line),
            Item::File(file) => {
                let file = &self.found[file];
                let (dir, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
                return row
                    .px(style::r(10.))
                    .gap(style::r(8.))
                    .ty(style::ty::LABEL)
                    .child(
                        icon(Icon::File, style::icon::I13)
                            .flex_none()
                            .text_color(style::faint()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(style::text())
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .text_color(style::faint())
                            .child(dir.to_owned())
                            .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(style::faint())
                            .child(thousands(file.lines.len() as u64))
                            .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
                    )
                    .into_any_element();
            }
        };
        let line = &self.found[file].lines[line];
        let selected = at == self.selected;
        row.id(("file-search-row", at))
            .px(style::r(10.))
            .gap(style::r(12.))
            .rounded(style::radius::R7)
            .cursor_pointer()
            .ty(base)
            .when(selected, |d| d.bg(style::sel()))
            // The pointer moves the highlight, so only one row is lit.
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != at {
                    this.keep = None;
                    this.highlight(at, ScrollStrategy::Nearest, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if this.selected != at {
                        this.highlight(at, ScrollStrategy::Nearest, cx);
                    }
                    this.choose(e.modifiers.secondary(cx), cx);
                }),
            )
            .when(selected && self.fresh, |d| {
                d.children(crate::dev_control::maybe_target(|| "file-search-selected"))
            })
            .child(
                div()
                    .flex_none()
                    .w(style::r(44.))
                    .text_right()
                    .text_color(style::faint())
                    .child(line.number.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(style::text2())
                    .child(crate::chat::composer::marked(&line.text, &line.hits, &[])),
            )
            .into_any_element()
    }

    /// The lines around the highlighted one, under their file's path.
    fn preview(&mut self, height: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let frame = div()
            .id("file-search-preview")
            .flex_none()
            .h(height)
            .w_full()
            .overflow_hidden()
            .border_t_1()
            .border_color(style::border())
            .bg(style::well());
        let view = cx.entity_id();
        let Some(preview) = &mut self.preview else {
            return frame.into_any_element();
        };
        let heading = div()
            .px(style::r(16.))
            .h(style::r(ROW))
            .flex()
            .items_center()
            .ty(style::ty::CAPTION.mono())
            .text_color(style::faint())
            .child(div().min_w_0().truncate().child(preview.path.clone()));
        let code = match &mut preview.code {
            Ok(code) => code,
            Err(why) => {
                return frame
                    .child(heading)
                    .child(
                        div()
                            .px(style::r(16.))
                            .py(style::r(8.))
                            .ty(style::ty::LABEL)
                            .text_color(style::wait())
                            .child(*why),
                    )
                    .into_any_element();
            }
        };
        let colors = style::well_syntax_colors();
        let lines = code.segments(0..code.rows.len(), Some(&colors), view, cx);
        let numbers = code.rows.iter().map(|row| match row {
            crate::chat::diff::Row::Line {
                number: Some(n), ..
            } => n.to_string(),
            _ => String::new(),
        });
        let color = chasm_ui::theme::Palette::current().selection;
        let rows = (lines.into_iter().zip(numbers).enumerate()).map(|(at, (line, number))| {
            let found = at == preview.at;
            div()
                .w_full()
                .h(style::r(PREVIEW_ROW))
                .px(style::r(16.))
                .flex()
                .items_center()
                .gap(style::r(12.))
                .when(found, |d| d.bg(style::alpha(style::accent(), 0.14)))
                .child(
                    div()
                        .flex_none()
                        .w(style::r(44.))
                        .text_right()
                        .text_color(if found { style::text() } else { style::faint() })
                        .child(number),
                )
                .child(div().flex_1().min_w_0().overflow_hidden().child(
                    InlineText::new(line.to_vec()).selectable(Some(Select {
                        state: self.selection.clone(),
                        key: (at, 0),
                        color,
                        registry: None,
                    })),
                ))
        });
        let rows: Vec<_> = rows.collect();
        frame
            .child(heading)
            .child(
                selectable::area(&self.selection, cx)
                    .ty(style::ty::CAPTION.code())
                    .text_color(style::text2())
                    .whitespace_nowrap()
                    .children(rows),
            )
            .children(crate::dev_control::maybe_target(|| "file-search-preview"))
            .into_any_element()
    }

    /// The options' buttons, beside the query.
    fn toggles(&self, cx: &Context<Self>) -> AnyElement {
        use chasm_terminal_view::{CASE_KEY, REGEX_KEY};
        type Of = fn(&mut Options) -> &mut bool;
        let options: [(_, _, _, _, _, Of); 3] = [
            (
                "file-search-case",
                "Aa",
                self.options.case,
                "Match case",
                CASE_KEY,
                |o| &mut o.case,
            ),
            (
                "file-search-word",
                "ab",
                self.options.word,
                "Whole word",
                WORD,
                |o| &mut o.word,
            ),
            (
                "file-search-regex",
                ".*",
                self.options.regex,
                "Regular expression",
                REGEX_KEY,
                |o| &mut o.regex,
            ),
        ];
        div()
            .flex_none()
            .flex()
            .gap(style::r(2.))
            .children(options.map(|(id, label, on, tip, key, of)| {
                find_bar::toggle(id, label, on)
                    .when(id == "file-search-word", |d| d.underline())
                    .children(crate::dev_control::maybe_target(|| id))
                    .tooltip_beside(move |_, cx| {
                        chasm_ui::tip::labelled(tip, Some(chasm_config::display_key(key)), cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(of, cx)))
            }))
            .into_any_element()
    }
}

/// The byte ranges in `text` of the characters at `hits`, joined where they
/// touch.
fn ranges(text: &str, hits: &[usize]) -> Vec<Range<usize>> {
    let mut hits = hits.iter().peekable();
    let mut found: Vec<Range<usize>> = Vec::new();
    for (n, (at, c)) in text.char_indices().enumerate() {
        if hits.next_if_eq(&&n).is_none() {
            continue;
        }
        let end = at + c.len_utf8();
        match found.last_mut() {
            Some(last) if last.end == at => last.end = end,
            _ => found.push(at..end),
        }
    }
    found
}

impl Render for FileSearch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use chasm_terminal_view::{ToggleCase, ToggleRegex};
        style::refresh_found_colors(&self.selection, cx);
        let rem = window.rem_size();
        let viewport = window.viewport_size();
        let panel_w = style::r(WIDTH).to_pixels(rem).min(viewport.width - px(48.));
        let narrow = panel_w < style::r(NARROW_BELOW).to_pixels(rem);
        let note = self.note(cx);
        let status = self.status();
        // The header, the fields' lines, the footer and the edges.
        let chrome = style::r(48. + PATHS + STATUS + 32.).to_pixels(rem) + px(6.);
        let body = (viewport.height * (1. - TOP) - px(24.) - chrome)
            .min(style::r(BODY).to_pixels(rem))
            .max(style::r(ROW * 3.).to_pixels(rem));
        let preview_row = style::r(PREVIEW_ROW).to_pixels(rem);
        let heading = style::r(ROW).to_pixels(rem);
        let room = match body > style::r(PREVIEW_ABOVE).to_pixels(rem) {
            true => (((body * 0.45 - heading) / preview_row) as usize).clamp(3, 15),
            false => 0,
        };
        if room > 0 && room != self.room {
            self.room = room;
            self.read_preview(cx);
        }
        let preview_h = match room {
            0 => px(0.),
            room => heading + preview_row * room as f32 + style::r(8.).to_pixels(rem),
        };
        let edit_key: SharedString = crate::keymap::direct_shortcut(Cmd::OpenInEditor, cx)
            .unwrap_or_else(|| chasm_editor::by_platform!("⌘↵", "Ctrl+↵").to_owned())
            .into();
        self.query.update(cx, |e, _| {
            e.sync_placeholder(match narrow {
                true => "Search files…",
                false => "Search files…  text in this worktree",
            })
        });
        let typed = !self.query.read(cx).text().is_empty();
        let stale = self.slow && !self.fresh;
        let toggles = self.toggles(cx);
        let preview = (room > 0 && note.is_none() && typed).then(|| {
            div()
                .flex_none()
                .when(stale, |d| d.opacity(0.5))
                .child(self.preview(preview_h, cx))
        });
        // A note alone stands where the status would.
        let status_row = typed && (note.is_none() || status.is_some());
        let mut list_h = body;
        if preview.is_some() {
            list_h -= preview_h;
        }
        if !status_row {
            list_h += style::r(STATUS).to_pixels(rem);
        }
        crate::sheet::modal_shell(
            crate::sheet::ModalShell {
                backdrop_id: "file-search-backdrop".into(),
                panel_id: "file-search".into(),
                key_context: KEY_CONTEXT,
                focus: &self.focus,
                width: style::r(WIDTH),
                align: crate::sheet::ModalAlign::Top(TOP),
                clip: true,
                stop_panel_click: true,
                in_place: false,
            },
            window,
            |panel| {
                panel
                    .child(crate::sheet::picker_header(
                        Icon::Search,
                        self.query.clone().into_any_element(),
                        Some(toggles),
                    ))
                    .child(
                        div()
                            .flex_none()
                            .h(style::r(PATHS))
                            .px(style::r(16.))
                            .flex()
                            .items_center()
                            .gap(style::r(10.))
                            .border_t_1()
                            .border_color(style::border())
                            .child(icon(Icon::Folder, style::icon::I13).text_color(style::faint()))
                            .child(div().flex_1().min_w_0().child(self.paths.clone())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .border_t_1()
                            .border_color(style::border())
                            .when(status_row, |d| {
                                d.child(
                                    div()
                                        .debug_selector(|| "file-search-status".to_owned())
                                        .h(style::r(STATUS))
                                        .px(style::r(16.))
                                        .flex()
                                        .items_center()
                                        .ty(style::ty::CAPTION)
                                        .text_color(style::muted())
                                        .child(div().min_w_0().truncate().children(status)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .relative()
                            .when(typed, |d| d.h(list_h))
                            .px(style::r(6.))
                            .when(stale, |d| d.opacity(0.5))
                            .when_some(note, |d, (text, error)| {
                                let color = if error { style::fail() } else { style::faint() };
                                d.child(
                                    div()
                                        .debug_selector(|| "file-search-note".to_owned())
                                        .px(style::r(10.))
                                        .py(style::r(18.))
                                        .ty(style::ty::LABEL)
                                        .text_color(color)
                                        .child(text),
                                )
                            })
                            .when(!self.items.is_empty(), |d| {
                                d.child(
                                    uniform_list(
                                        "file-search-list",
                                        self.items.len(),
                                        cx.processor(|this, range: Range<usize>, _, cx| {
                                            range.map(|at| this.item(at, cx)).collect::<Vec<_>>()
                                        }),
                                    )
                                    .track_scroll(&self.scroll)
                                    .size_full(),
                                )
                                .child(
                                    chasm_ui::scroll_edges::scroll_edges(
                                        "file-search-edges",
                                        &self.scroll,
                                    ),
                                )
                            })
                            .when(self.ended.is_some() && self.running.is_none(), |d| {
                                d.children(crate::dev_control::maybe_target(|| "file-search-ended"))
                            }),
                    )
                    .children(preview)
                    .child(
                        crate::sheet::picker_footer()
                            .when(!narrow, |d| d.child(key_hint(&["↑", "↓"], "choose")))
                            .child(key_hint(&["↵"], "open"))
                            .child(key_hint(&[edit_key], "open in editor"))
                            .when(!narrow, |d| d.child(key_hint(&["⇥"], "paths")))
                            .child(div().flex_1())
                            .child(key_hint(&["esc"], "close")),
                    )
                    .into_any_element()
            },
        )
        .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
        .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(false, "enter", cx)))
        .on_action(cx.listener(|this, _: &ConfirmOther, _, cx| this.confirm(true, "enter", cx)))
        .on_action(cx.listener(|this, EditFile(key), _, cx| this.confirm(true, key, cx)))
        .on_action(cx.listener(|this, _: &Complete, window, cx| this.other_field(window, cx)))
        .on_action(cx.listener(|this, _: &ToggleCase, _, cx| this.toggle(|o| &mut o.case, cx)))
        .on_action(cx.listener(|this, _: &ToggleWord, _, cx| this.toggle(|o| &mut o.word, cx)))
        .on_action(cx.listener(|this, _: &ToggleRegex, _, cx| this.toggle(|o| &mut o.regex, cx)))
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| {
            cx.emit(FileSearchEvent::Dismissed(Some("escape".to_owned())))
        }))
        .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, _| {
            if this.down.as_ref() == Some(&event.keystroke.key) {
                this.down = None;
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| cx.emit(FileSearchEvent::Dismissed(None))),
        )
    }
}
