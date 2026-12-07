//! The composer under the dock: the session's draft in an editor, and what
//! sending it does now. Enter sends, or queues while a turn runs; ⌘Enter
//! steers the running turn; Esc in an empty composer interrupts it.
//!
//! A `/` starting the prompt, or an `@` starting a word, opens a menu of
//! the agent's commands or the worktree's files ([`completion`]). While it
//! shows, ↑ and ↓ move in it, Enter chooses, Tab chooses or opens a
//! directory, and Esc closes it. A mention of a file that exists, and a
//! command the agent has, are drawn as pills, and Backspace after a
//! mention deletes all of it.
//!
//! Otherwise ↑ with the caret on the first row recalls earlier prompts
//! ([`recall`]): the session's own, then its project's. ↓ on the last row
//! steps forward again, and past the newest back to the draft.
//!
//! The foot shows the model, and for a harness that has them the mode and
//! reasoning effort ([`settings`]). ⇧⇥ cycles a never-run session's agent,
//! and any other session's mode.

use std::path::{Path, PathBuf};

use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::{ApprovalMode, Attachment, Harness, LiveState};
use chasm_protocol::{Action, FetchBody, FetchReq, LiveSnapshot, SendMode};
use chasm_ui::menu::{MenuItem, menu_panel};
use gpui::{
    AnyElement, App, Context, Div, Entity, ExternalPaths, Focusable, FontWeight, HighlightStyle,
    Hsla, KeyBinding, MouseButton, ScrollHandle, SharedString, StyledText, Task, Window, actions,
    anchored, deferred, div, font, prelude::*, px,
};

use super::completion::{self, Choice, Entry, Kind, Trigger};
use super::foot::{self, PillText, Squeeze};
use super::mentions;
use super::recall;
use super::ui::{Cap, kbd};
use super::{ChatView, Mode};
use super::{attachments, meta};
use crate::actions::{Actions, Busy};
use crate::files::FileIndex;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

actions!(
    composer,
    [
        Send,
        Steer,
        Stop,
        CycleAgent,
        RecallBack,
        RecallForward,
        MenuUp,
        MenuDown,
        MenuChoose,
        MenuOpen,
        MenuClose,
        DeleteMention
    ]
);

const CONTEXT: &str = "Composer";
/// The composer's context while its completion menu shows.
const MENU_CONTEXT: &str = "Composer Completion";
/// The composer's context while its completion menu shows that nothing
/// matches: keys other than Esc do what they would without it.
const EMPTY_MENU_CONTEXT: &str = "Composer NoCompletion";
/// How far left of its `@` the file menu starts.
const FILE_MENU_LEAD: f32 = 30.;
/// The file menu's width, at most.
const FILE_MENU_WIDTH: f32 = 500.;
/// The menu list's height, at most (`.acl`).
const MENU_LIST_MAX: f32 = 296.;
/// Lists of files up to this long are searched on the main thread.
const SEARCH_INLINE: usize = 5_000;

/// Binds the composer's keys, over the editor's own: call after
/// [`chasm_editor::init`].
pub fn init(cx: &mut App) {
    let ctx = Some("Composer > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", Send, ctx),
        KeyBinding::new("cmd-enter", Steer, ctx),
        KeyBinding::new("escape", Stop, ctx),
        // Over the editor's outdent, for a harness that has a choice.
        KeyBinding::new("shift-tab", CycleAgent, ctx),
        // Over the editor's, when the caret is on the edge row.
        KeyBinding::new("up", RecallBack, ctx),
        KeyBinding::new("down", RecallForward, ctx),
        // Over the editor's; it passes on what isn't a mention.
        KeyBinding::new("backspace", DeleteMention, ctx),
    ]);
    // After the composer's, so these win while the menu shows.
    let menu = Some("Completion > Editor");
    cx.bind_keys([
        KeyBinding::new("up", MenuUp, menu),
        KeyBinding::new("ctrl-p", MenuUp, menu),
        KeyBinding::new("down", MenuDown, menu),
        KeyBinding::new("ctrl-n", MenuDown, menu),
        KeyBinding::new("tab", MenuOpen, menu),
        KeyBinding::new("enter", MenuChoose, menu),
        KeyBinding::new("escape", MenuClose, menu),
        KeyBinding::new("escape", MenuClose, Some("NoCompletion > Editor")),
    ]);
}

/// The composer's completion menu.
#[derive(Default)]
pub(super) struct Completing {
    /// The word being completed, while the menu is open.
    trigger: Option<Trigger>,
    pub(super) entries: Vec<Entry>,
    pub(super) selected: usize,
    /// The worktree's files the entries were found in.
    listing: Option<crate::files::Paths>,
    /// The word whose menu Esc closed, by its kind and start: it stays
    /// closed until the caret leaves the word.
    dismissed: Option<(Kind, usize)>,
    /// Where the file menu was last drawn, by its word's start: kept for
    /// a frame whose text the editor hasn't laid out yet.
    left: std::cell::Cell<Option<(usize, gpui::Pixels)>>,
    scroll: ScrollHandle,
    /// The kind and query the choices are for. Until they are for the
    /// word's, choosing does nothing.
    answered: Option<(Kind, String)>,
    /// Counts file searches; only the latest one's answer shows.
    search: u64,
    _searching: Option<Task<()>>,
}

impl Completing {
    /// Whether the menu shows: with choices, or once it is known there
    /// are none.
    pub(super) fn showing(&self) -> bool {
        self.trigger.is_some() && (!self.entries.is_empty() || self.current())
    }

    fn kind(&self) -> Option<Kind> {
        self.trigger.as_ref().map(|t| t.kind)
    }

    /// Whether the choices answer the word being completed.
    fn current(&self) -> bool {
        self.trigger.as_ref().is_some_and(|t| {
            self.answered
                .as_ref()
                .is_some_and(|(kind, query)| *kind == t.kind && *query == t.query)
        })
    }
}

/// The dark prototype's composer text.
fn editor_style() -> EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    EditorStyle {
        font: font(chasm_editor::platform::ui_font()),
        font_size: style::ty::BODY.design_size(),
        line_height: style::ty::BODY.design_line(),
        padding_x: px(14.),
        padding_top: px(11.),
        padding_bottom: px(4.),
        text: style::text().into(),
        heading: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some((2, 12)),
        ..palette.editor_style()
    }
}

/// What the session's turn allows the composer to do.
pub(super) struct Turn {
    /// The running turn, which a steer or an interrupt addresses.
    pub running: Option<chasm_model::TurnId>,
    /// A request Chasm doesn't understand is open: only deny and interrupt.
    pub unsupported: bool,
}

impl Turn {
    pub fn of(live: Option<&LiveSnapshot>) -> Self {
        let state = live.map(|l| &l.state);
        Self {
            running: state.and_then(|s| match &s.turn {
                chasm_model::TurnState::Running { turn, .. } => Some(*turn),
                chasm_model::TurnState::Idle {} => None,
            }),
            unsupported: state.is_some_and(|s| {
                s.open_requests
                    .iter()
                    .any(|r| matches!(r.req, chasm_model::Request::Unsupported { .. }))
            }),
        }
    }
}

impl ChatView {
    /// The composer's editor, holding the session's draft. It isn't
    /// focused: the host focuses an active chat's composer when it means to.
    pub(super) fn new_editor(
        session: chasm_model::SessionId,
        mode: Mode,
        actions: &Entity<Actions>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let text = actions
            .read(cx)
            .draft(session)
            .map(|d| d.text().to_owned())
            .unwrap_or_default();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(&text, cx);
            editor.set_markdown(false, cx);
            chasm_ui::theme::follow_zoom(&mut editor, |_| editor_style(), cx);
            editor.set_read_only(mode != Mode::Active, cx);
            let end = text.len();
            editor.select_range(end..end, cx);
            editor
        });
        let chat = cx.entity().downgrade();
        editor.update(cx, |editor, _| {
            editor.set_paste_handler(move |item, window, cx| {
                let Some(intakes) = attachments::pasted(item) else {
                    return false;
                };
                let chat = chat.clone();
                // The editor is being updated: take it in after.
                window.defer(cx, move |window, cx| {
                    chat.update(cx, |this, cx| this.take_in(intakes, window, cx))
                        .ok();
                });
                true
            });
        });
        cx.subscribe(&editor, |this, editor, event: &EditorEvent, cx| {
            if *event == EditorEvent::Edited {
                let text = editor.read(cx).text().to_owned();
                if !this.recall.showing(&text) {
                    this.recall.end();
                }
                if this.draft_text(cx) != text {
                    let session = this.session;
                    this.actions
                        .update(cx, |a, cx| a.edited(session, &text, cx));
                }
            }
            if matches!(
                event,
                EditorEvent::Edited
                    | EditorEvent::SelectionChanged(_)
                    | EditorEvent::ExtraSelectionsChanged
            ) {
                this.complete(false, cx);
            }
            if *event == EditorEvent::Edited {
                this.paint_mentions(cx);
            }
        })
        .detach();
        let handle = editor.read(cx).focus_handle(cx);
        cx.on_blur(&handle, window, |this, _, cx| {
            let session = this.session;
            this.actions.update(cx, |a, cx| a.flush(session, cx));
            // The composer's ring follows its focus.
            cx.notify();
        })
        .detach();
        cx.on_focus(&handle, window, |_, _, cx| cx.notify())
            .detach();
        editor
    }

    /// Takes pasted or dropped `intakes` into the draft: text at the
    /// cursor, and files as attachments once read and stored, off the main
    /// thread.
    pub(crate) fn take_in(
        &mut self,
        intakes: Vec<attachments::Intake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode != Mode::Active {
            return;
        }
        for intake in intakes {
            match intake {
                attachments::Intake::Text(text) => {
                    self.editor
                        .update(cx, |e, cx| e.paste_text(&text, window, cx));
                }
                // An answer to the open form stays text, however long.
                attachments::Intake::Files(files)
                    if self.own_answer_to(cx).is_some()
                        && files
                            .iter()
                            .all(|f| matches!(f, attachments::Pending::Text(_))) =>
                {
                    for f in files {
                        if let attachments::Pending::Text(text) = f {
                            self.editor
                                .update(cx, |e, cx| e.paste_text(&text, window, cx));
                        }
                    }
                }
                attachments::Intake::Files(files) => {
                    let session = self.session;
                    self.actions
                        .update(cx, |a, cx| a.import(session, files, cx));
                }
            }
        }
    }

    /// Opens, updates or closes the completion menu for the word at the
    /// caret. Unless `again`, choices already found for it are kept.
    pub(super) fn complete(&mut self, again: bool, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        // A recalled prompt opens no menu, so ↑ and ↓ go on walking.
        let found = (self.mode == Mode::Active
            && editor.extra_selections().is_empty()
            && !self.recall.showing(editor.text()))
        .then(|| completion::trigger(editor.text(), editor.selected_range()))
        .flatten();
        let menu = &mut self.completing;
        let Some(found) = found else {
            menu.dismissed = None;
            self.close_menu(cx);
            return;
        };
        if menu.dismissed == Some((found.kind, found.range.start)) {
            self.close_menu(cx);
            return;
        }
        menu.dismissed = None;
        if menu.trigger.as_ref() == Some(&found) && !again && menu.current() {
            return;
        }
        let same = menu
            .trigger
            .as_ref()
            .is_some_and(|t| t.kind == found.kind && t.query == found.query);
        if !same {
            menu.selected = 0;
            menu.scroll.scroll_to_item(0);
        }
        if menu.kind() != Some(found.kind) {
            menu.entries.clear();
            menu.answered = None;
        }
        let query = found.query.clone();
        let kind = found.kind;
        menu.trigger = Some(found);
        match kind {
            Kind::Command => {
                let choices = self
                    .live_ref(cx)
                    .map(|l| completion::commands(l.commands(), &query))
                    .unwrap_or_default();
                self.show_choices((kind, query), choices, cx);
            }
            Kind::File => self.search_files(query, cx),
        }
    }

    /// Searches the worktree's files for `query`, on the main thread for
    /// a short list and off it for a long one. Until a list is read, or a
    /// long search is done, the menu shows what it did.
    fn search_files(&mut self, query: String, cx: &mut Context<Self>) {
        let answers = (Kind::File, query.clone());
        self.completing.search += 1;
        self.completing._searching = None;
        let Some((root, inside)) = self.files_root() else {
            self.show_choices(answers, Vec::new(), cx);
            return;
        };
        let index = FileIndex::global(cx);
        let Some(paths) = index.update(cx, |index, cx| index.paths(&root, cx)) else {
            return;
        };
        let resolved = completion::resolve(&query, &inside);
        // A mention of a file is done, unless another file's name goes on
        // from it; a directory's goes on to what it holds.
        let exact = completion::mentioned(&query, &inside);
        let at_end = self
            .completing
            .trigger
            .as_ref()
            .is_some_and(|t| t.range.end == t.range.start + 1 + query.len());
        if at_end
            && !exact.ends_with('/')
            && paths.contains(&exact)
            && !paths
                .paths
                .iter()
                .any(|p| p.len() > exact.len() && p.starts_with(exact.as_str()))
        {
            self.close_menu(cx);
            return;
        }
        self.completing.listing = Some(paths.clone());
        if paths.paths.len() <= SEARCH_INLINE {
            self.show_choices(answers, completion::files(&paths, &resolved), cx);
            return;
        }
        let search = self.completing.search;
        let task = cx.background_spawn(async move { completion::files(&paths, &resolved) });
        self.completing._searching = Some(cx.spawn(async move |this, cx| {
            let choices = task.await;
            this.update(cx, |this, cx| {
                if this.completing.search == search {
                    this.show_choices(answers, choices, cx);
                }
            })
            .ok();
        }));
    }

    fn show_choices(
        &mut self,
        answers: (Kind, String),
        choices: Vec<Entry>,
        cx: &mut Context<Self>,
    ) {
        let menu = &mut self.completing;
        menu.selected = menu.selected.min(choices.len().saturating_sub(1));
        menu.entries = choices;
        menu.answered = Some(answers);
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        let menu = &mut self.completing;
        menu._searching = None;
        menu.answered = None;
        if menu.trigger.take().is_some() || !menu.entries.is_empty() {
            menu.entries.clear();
            cx.notify();
        }
    }

    /// The menu's choices changed under it: the agent's commands, the
    /// worktree's files, or which worktree it is.
    pub(super) fn choices_changed(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.completing.kind() == Some(kind) {
            self.complete(true, cx);
        }
        self.paint_mentions(cx);
        // Sent prompts draw their mentions from the same lists.
        cx.notify();
    }

    /// The draft's mentions of files that exist, and its command if the
    /// agent has it, as pills behind them.
    pub(super) fn paint_mentions(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().to_owned();
        let listing = if text.contains('@') {
            self.files_root().and_then(|(root, inside)| {
                let index = FileIndex::global(cx);
                Some((index.update(cx, |i, cx| i.paths(&root, cx))?, inside))
            })
        } else {
            None
        };
        let harness = self.harness();
        let commands = self.live_ref(cx).map_or(&[][..], |l| l.commands());
        let mut pills = Vec::new();
        for token in mentions::tokens(&text) {
            if known_mention(&token.kind, harness, commands, listing.as_ref()) {
                let color = match token.kind {
                    mentions::Token::Command(_) => style::ask(),
                    _ => style::accent(),
                };
                let alpha = if matches!(token.kind, mentions::Token::Command(_)) {
                    0.18
                } else {
                    0.2
                };
                pills.push((token.range, Hsla::from(style::alpha(color, alpha))));
            }
        }
        self.editor.update(cx, |e, cx| e.set_decorations(pills, cx));
    }

    /// Deletes the mention of a known file just before the caret whole,
    /// as a chip; anything else goes to the editor's Backspace.
    fn delete_mention(&mut self, cx: &mut Context<Self>) -> bool {
        // While the menu is open the word is a query being edited.
        if self.completing.showing() {
            return false;
        }
        let editor = self.editor.read(cx);
        let range = editor.selected_range();
        if !range.is_empty() || !editor.extra_selections().is_empty() {
            return false;
        }
        let text = editor.text();
        let Some(token) = mentions::tokens(text)
            .into_iter()
            .find(|t| t.range.end == range.end)
        else {
            return false;
        };
        let mentions::Token::Path(path) = &token.kind else {
            return false;
        };
        let Some((root, inside)) = self.files_root() else {
            return false;
        };
        let index = FileIndex::global(cx);
        let known = index
            .update(cx, |i, cx| i.paths(&root, cx))
            .is_some_and(|l| l.contains(&completion::mentioned(path, &inside)));
        if !known {
            return false;
        }
        self.editor.update(cx, |editor, cx| {
            editor.replace_range(token.range.clone(), "", cx);
            editor.select_range(token.range.start..token.range.start, cx);
        });
        true
    }

    /// The worktree whose files `@` completes, and the session's directory
    /// relative to it.
    pub(super) fn files_root(&self) -> Option<(PathBuf, String)> {
        let facts = self.facts.as_ref()?;
        let root = facts
            .worktree
            .as_ref()
            .map_or(facts.cwd.as_str(), |(w, _)| w.path.as_str());
        let inside = Path::new(&facts.cwd)
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .unwrap_or_default()
            .to_owned();
        Some((PathBuf::from(root), inside))
    }

    fn move_in_menu(&mut self, down: bool, cx: &mut Context<Self>) {
        let menu = &mut self.completing;
        let len = menu.entries.len();
        if len == 0 {
            return;
        }
        menu.selected = if down {
            (menu.selected + 1) % len
        } else {
            (menu.selected + len - 1) % len
        };
        menu.scroll.scroll_to_item(menu.selected);
        cx.notify();
    }

    /// Puts the choice at `ix` in the draft in place of the word, or with
    /// `open` goes on to what a directory holds.
    fn choose(&mut self, ix: usize, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.completing.entries.get(ix) {
            let choice = entry.choice.clone();
            let answered = self.completing.answered.clone();
            self.put(choice, answered, open, window, cx);
        }
    }

    /// Puts `choice`, one of the choices `answered`, in the draft in place
    /// of the word, if they still answer it.
    fn put(
        &mut self,
        choice: Choice,
        answered: Option<(Kind, String)>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = &self.completing;
        let Some(trigger) = menu.trigger.clone() else {
            return;
        };
        if !menu.current() || menu.answered != answered {
            return;
        }
        let inside = self.files_root().map(|(_, d)| d).unwrap_or_default();
        let harness = self.harness();
        self.editor.update(cx, |editor, cx| {
            let (range, insert, caret) =
                choice.accept(editor.text(), &trigger, &inside, open, harness);
            editor.replace_range(range, &insert, cx);
            editor.select_range(caret..caret, cx);
            editor.focus_handle(cx).focus(window, cx);
        });
    }

    /// The completion menu above the composer while the composer has focus
    /// (`.acm`): the choices under their headings, or why there are none,
    /// and a footer naming where the selected one is from and the keys.
    /// The command menu spans the composer; the file menu starts by its
    /// `@`. Choosing with the pointer leaves the focus in the editor.
    fn completion_menu(
        &self,
        focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = &self.completing;
        if !focused || !menu.showing() {
            return None;
        }
        let kind = menu.kind()?;
        let editor = self.editor.read(cx);
        let bounds = editor.bounds();
        let full = bounds.map_or(px(560.), |b| b.size.width);
        let (width, left) = match kind {
            Kind::Command => (full, px(0.)),
            Kind::File => {
                let rem = window.rem_size();
                let width = full.min(style::r(FILE_MENU_WIDTH).to_pixels(rem));
                let start = menu.trigger.as_ref().map_or(0, |t| t.range.start);
                let x = match (editor.offset_bounds(start), bounds) {
                    (Some(at), Some(b)) => {
                        let x = at.origin.x - b.origin.x - style::r(FILE_MENU_LEAD).to_pixels(rem);
                        menu.left.set(Some((start, x)));
                        x
                    }
                    _ => {
                        // The editor lays the new text out in this frame;
                        // the next one places the menu under it.
                        window.request_animation_frame();
                        menu.left
                            .get()
                            .filter(|(at, _)| *at == start)
                            .map_or(px(0.), |(_, x)| x)
                    }
                };
                (width, x.min(full - width).max(px(0.)))
            }
        };
        let harness = self.harness().display_name();
        let rows = menu.entries.iter().enumerate().map(|(ix, entry)| {
            let lit = ix == menu.selected;
            let row = match &entry.choice {
                Choice::Command(command) => command_row(command, self.harness(), &entry.hits, lit),
                Choice::File(path) => {
                    let change = menu.listing.as_ref().and_then(|l| l.change(path));
                    file_row(path, &entry.hits, change, lit)
                }
            };
            let row = row
                .id(("completion", ix))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.completing.selected != ix {
                        this.completing.selected = ix;
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, {
                    let choice = entry.choice.clone();
                    let answered = menu.answered.clone();
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.put(choice.clone(), answered.clone(), false, window, cx);
                    })
                });
            // A heading belongs to the row under it, so rows scroll into
            // view with theirs.
            div()
                .flex_none()
                .flex()
                .flex_col()
                .children(
                    entry
                        .heading
                        .as_ref()
                        .map(|h| menu_heading(&h.text, h.code, ix == 0)),
                )
                .child(row)
        });
        let list = div()
            .id("completion-menu")
            .flex()
            .flex_col()
            .max_h(style::r(MENU_LIST_MAX))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .p(style::space::S4)
            .children(rows);
        let list = if menu.entries.is_empty() {
            let query = menu.trigger.as_ref().map_or("", |t| t.query.as_str());
            let (title, hint) = match kind {
                // A list on its way can't rule out what was typed.
                Kind::Command if self.live_ref(cx).is_some_and(|l| l.commands_pending()) => (
                    div()
                        .debug_selector(|| "commands-loading".to_owned())
                        .child(format!("Loading {harness} commands…")),
                    format!("↵ sends /{query} to {harness} as typed"),
                ),
                Kind::Command if self.live_ref(cx).is_some_and(|l| !l.commands().is_empty()) => (
                    empty_title("No command matches ", &format!("/{query}"), ""),
                    format!("↵ sends it to {harness} as typed"),
                ),
                Kind::Command => (
                    empty_title(&format!("{harness} has no commands Chasm can list"), "", ""),
                    "Type one in full; ↵ sends it as typed".to_owned(),
                ),
                Kind::File => {
                    let name = self
                        .files_root()
                        .and_then(|(root, _)| root.file_name()?.to_str().map(str::to_owned))
                        .unwrap_or_default();
                    (
                        empty_title(
                            "No file matches ",
                            &format!("@{query}"),
                            &format!(" in {name}"),
                        ),
                        "esc keeps it as plain text".to_owned(),
                    )
                }
            };
            list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(3.))
                    .px(style::space::S6)
                    .pt(style::r(8.))
                    .pb(style::r(9.))
                    .child(title)
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(hint),
                    ),
            )
        } else {
            list
        };
        let pending = kind == Kind::Command
            && !menu.entries.is_empty()
            && self.live_ref(cx).is_some_and(|l| l.commands_pending());
        let source = menu
            .entries
            .get(menu.selected)
            .map(|entry| match &entry.choice {
                // The list shown is the last one read; a fresh one is on
                // its way.
                Choice::Command(_) if pending => div()
                    .debug_selector(|| "commands-refreshing".to_owned())
                    .child(format!("Updating {harness} commands…")),
                Choice::Command(command) => {
                    div().child(SharedString::from(command_source(command, harness)))
                }
                Choice::File(path) if path.ends_with('/') => div()
                    .flex()
                    .child(code_text(path))
                    .child(" · ⇥ opens it, ↵ mentions the folder"),
                Choice::File(_) => div().flex().children(self.files_root().map(|(root, _)| {
                    code_text(&format!(
                        "{}/",
                        crate::sidebar::tilde(&root.to_string_lossy())
                    ))
                })),
            });
        let verb = match kind {
            Kind::Command => "insert",
            Kind::File => "mention",
        };
        let keys: Vec<Div> = if menu.entries.is_empty() {
            vec![key_hint(&["esc"], Some("close"))]
        } else {
            vec![
                key_hint(&["↑", "↓"], None),
                key_hint(&["↵"], Some(verb)),
                key_hint(&["esc"], None),
            ]
        };
        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S12)
            .h(style::r(29.))
            .px(style::space::S10)
            .border_t_1()
            .border_color(style::border())
            .bg(style::mix(style::bg(), 0.35, style::panel2()))
            .text_color(style::faint())
            .ty(style::ty::CAPTION)
            .whitespace_nowrap()
            .child(div().flex_1().min_w_0().overflow_hidden().children(source))
            .children(keys);
        let panel = chasm_ui::menu::panel(&chasm_ui::theme::Palette::dark())
            .id("completion-panel")
            .p_0()
            .w(width)
            .rounded(style::radius::R9)
            .bg(style::panel2())
            .border_color(style::edge())
            .overflow_hidden()
            .mb(style::r(6.))
            // The editor keeps the focus when the pointer misses a row.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
            })
            .child(list)
            .child(footer);
        Some(
            div()
                .absolute()
                .top_0()
                .left(left)
                .child(
                    deferred(
                        anchored()
                            .anchor(gpui::Anchor::BottomLeft)
                            .snap_to_window_with_margin(px(8.))
                            .child(panel),
                    )
                    .with_priority(1),
                )
                .into_any_element(),
        )
    }

    fn detach(&mut self, attachment: &Attachment, cx: &mut Context<Self>) {
        let session = self.session;
        let mut list = self.draft_attachments(cx);
        if let Some(ix) = list.iter().position(|a| a == attachment) {
            list.remove(ix);
            self.actions
                .update(cx, |a, cx| a.set_attachments(session, list, cx));
        }
    }

    fn draft_attachments(&self, cx: &App) -> Vec<Attachment> {
        self.actions
            .read(cx)
            .draft(self.session)
            .map(|d| d.attachments().to_vec())
            .unwrap_or_default()
    }

    /// The draft's chips, removable.
    fn chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.draft_attachments(cx);
        let importing = self.actions.read(cx).importing(self.session);
        if list.is_empty() && !importing {
            return None;
        }
        let chat = cx.entity().downgrade();
        let mut chips: Vec<_> = list
            .iter()
            .enumerate()
            .map(|(ix, a)| {
                let chat = chat.clone();
                let attachment = a.clone();
                attachments::chip(
                    ix,
                    a,
                    move |cx| {
                        chat.update(cx, |this, cx| this.detach(&attachment, cx))
                            .ok();
                    },
                    cx,
                )
            })
            .collect();
        if importing {
            chips.push(attachments::attaching());
        }
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(style::space::S6)
                .px(style::r(10.))
                .pt(style::r(10.))
                .children(chips)
                .into_any_element(),
        )
    }

    fn draft_text(&self, cx: &App) -> String {
        self.actions
            .read(cx)
            .draft(self.session)
            .map(|d| d.text().to_owned())
            .unwrap_or_default()
    }

    /// Steps back (`back`) or forward through earlier prompts, if the caret
    /// is on the edge row that way: back from the first, forward from the
    /// last while a prompt shows. Whether it took the key. A first step
    /// back asks chasmd for the prompts, and is taken once they come.
    pub(super) fn recall_step(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        if self.mode != Mode::Active {
            return false;
        }
        let editor = self.editor.read(cx);
        let text = editor.text().to_owned();
        let selection = editor.selected_range();
        let edge = editor.extra_selections().is_empty()
            && selection.is_empty()
            && editor.caret_on_edge_row(!back);
        if !edge || (!back && !self.recall.showing(&text)) {
            return false;
        }
        if !self.recall.listed() {
            if !back {
                return false;
            }
            // One ask at a time; the step waits on it.
            if self.recall.asked.is_some() {
                return true;
            }
            let sessions = self
                .facts
                .as_ref()
                .map_or_else(|| vec![self.session], |f| f.recall.clone());
            let what = FetchReq::PromptHistory {
                sessions,
                limit: recall::LIMIT,
            };
            let req = self.hub.update(cx, |hub, _| hub.fetch(what));
            self.recall.asked = Some((req, text, selection));
            return true;
        }
        match self.recall.step(back, &text) {
            Some(shown) => {
                self.show_recalled(&shown, back, cx);
                true
            }
            // The oldest prompt stays, with the caret where it is.
            None => back && self.recall.walking(),
        }
    }

    /// Takes the prompts chasmd listed for a walk, and the step back asked
    /// for while the text and caret are still where it was asked. A failed
    /// or empty list isn't kept, so the next ↑ asks again.
    pub(super) fn recall_listed(&mut self, fetched: &crate::sync::Fetched, cx: &mut Context<Self>) {
        let Some((req, asked_on, selection)) = &self.recall.asked else {
            return;
        };
        if fetched.req != *req {
            return;
        }
        let (asked_on, selection) = (asked_on.clone(), selection.clone());
        self.recall.asked = None;
        let prompts = match &fetched.body {
            Ok(FetchBody::PromptHistory { prompts }) if !prompts.is_empty() => prompts.clone(),
            _ => return,
        };
        self.recall.listed_as(prompts);
        let editor = self.editor.read(cx);
        let unmoved = editor.text() == asked_on
            && editor.selected_range() == selection
            // A menu with choices takes ↑; an empty one lets it through.
            && (!self.completing.showing() || self.completing.entries.is_empty());
        if unmoved && let Some(shown) = self.recall.step(true, &asked_on) {
            self.show_recalled(&shown, true, cx);
        }
    }

    /// Shows a recalled prompt with the caret where the walk goes on from:
    /// its start going back, its end going forward.
    fn show_recalled(&mut self, text: &str, back: bool, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.set_text(text, cx);
            let at = if back { 0 } else { text.len() };
            editor.select_range(at..at, cx);
        });
        self.close_menu(cx);
    }

    /// Shows the draft's text if it changed other than by typing: chasmd's
    /// draft, a send clearing it, or a rejected send restoring it.
    pub(super) fn sync_editor(&mut self, cx: &mut Context<Self>) {
        let text = self.draft_text(cx);
        self.editor.update(cx, |editor, cx| {
            if editor.text() != text {
                editor.set_text(&text, cx);
                let end = text.len();
                editor.select_range(end..end, cx);
            }
        });
    }

    fn send(&mut self, mode: SendMode, cx: &mut Context<Self>) {
        if self.mode != Mode::Active {
            return;
        }
        let turn = Turn::of(self.live_snapshot(cx).as_deref());
        if turn.unsupported {
            return;
        }
        // An open form takes the text as an answer.
        if mode == SendMode::Queue && self.draft_attachments(cx).is_empty() {
            let text = self.draft_text(cx);
            if self.own_answer(&text, cx) {
                return;
            }
        }
        // A steer needs a turn to land in, and an agent that takes one;
        // without either it is a prompt.
        let mode = match (mode, turn.running) {
            (SendMode::Steer, None) => SendMode::Queue,
            (SendMode::Steer, Some(_)) if !self.steers() => SendMode::Queue,
            (mode, _) => mode,
        };
        let session = self.session;
        self.actions.update(cx, |a, cx| a.send(session, mode, cx));
    }

    pub(super) fn interrupt(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Active {
            return;
        }
        let Some(turn) = Turn::of(self.live_snapshot(cx).as_deref()).running else {
            return;
        };
        let session = self.session;
        self.actions.update(cx, |a, cx| {
            a.act(
                Busy::Interrupt(session),
                Action::Interrupt { session, turn },
                cx,
            )
        });
    }

    pub(super) fn composer(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let chips = self.chips(cx);
        let turn = Turn::of(self.live_ref(cx));
        let can_act = self.hub.read(cx).state().can_act();
        let actions = self.actions.read(cx);
        let draft = actions.draft(self.session);
        let empty = draft.is_none_or(|d| d.is_blank());
        // Held until what is being attached is.
        let sending = draft.is_some_and(|d| d.sending()) || actions.importing(self.session);
        let conflict = draft.is_some_and(|d| d.conflict().is_some());
        let stopping = actions.is_busy(&Busy::Interrupt(self.session));
        let focused = self.editor.read(cx).focus_handle(cx).is_focused(window);
        let harness = self.harness();
        // A harness that cancels at once has no stopping phase to show.
        let lingers = harness.caps().interrupt_turn_scoped;

        let foot_action = if turn.running.is_some() && empty {
            let enabled = can_act && !stopping;
            if stopping && lingers {
                send_button("stop", "Stopping…", None, false, Press::Dimmed).into_any_element()
            } else {
                send_button("stop", "Stop", Some("esc"), false, Press::when(enabled))
                    .child(stop_square())
                    .when(enabled, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.interrupt(cx)))
                    })
                    .when(!lingers, |b| {
                        let tip = SharedString::from(format!(
                            "Stop the turn. {} cancels the running command.",
                            harness.as_str()
                        ));
                        b.tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
                    })
                    .into_any_element()
            }
        } else {
            let enabled = can_act && !empty && !sending && !conflict && !turn.unsupported;
            let label = if turn.running.is_some() {
                "Queue"
            } else {
                "Send"
            };
            let blocked = !can_act || sending || conflict || turn.unsupported;
            // An empty composer's button is plain rather than dimmed.
            let press = if enabled {
                Press::Live
            } else if empty && !blocked {
                Press::Idle
            } else {
                Press::Dimmed
            };
            send_button("send", label, Some("↵"), enabled, press)
                .when(enabled, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| this.send(SendMode::Queue, cx)))
                })
                .into_any_element()
        };
        let held = self.setup_row().is_some();
        let hint: Option<AnyElement> = if turn.unsupported {
            Some(hint_text(
                "Deny the request or interrupt to go on",
                style::wait(),
            ))
        } else if !can_act {
            Some(hint_text(
                "Offline: the draft is saved once chasmd is back",
                style::wait(),
            ))
        } else if held {
            Some(hint_text("Sends when the worktree is ready", style::wait()))
        } else if turn.running.is_some() && !empty && self.steers() {
            Some(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(style::space::S5)
                    .child(kbd("⌘↵", Cap::Outline))
                    .child("steer")
                    .into_any_element(),
            )
        } else {
            None
        };
        let placeholder = (empty && draft.is_none_or(|d| d.text().is_empty())).then(|| {
            div()
                .absolute()
                .top(style::r(11.))
                .left(style::space::S14)
                .ty(style::ty::BODY)
                .text_color(style::faint())
                .child(match (turn.running, self.own_answer_to(cx)) {
                    _ if held => {
                        let waiting = self.live_ref(cx).is_some_and(|l| !l.queued.is_empty());
                        SharedString::from(if waiting {
                            "Add more while you wait"
                        } else {
                            "Write the first prompt while the worktree is set up"
                        })
                    }
                    (_, Some(n)) => {
                        SharedString::from(format!("Type your own answer to question {n}"))
                    }
                    (Some(_), None) if self.steers() => {
                        "Queue a follow-up, or steer with ⌘↵".into()
                    }
                    (Some(_), None) => "Queue a follow-up".into(),
                    (None, None) => {
                        format!("Message {}", crate::harness::short_name(harness)).into()
                    }
                })
        });
        let squeeze = self.foot_squeeze(self.run_alive(cx), window, cx);
        let editor_box = composer_box(
            div()
                .flex()
                .flex_col()
                .children(chips)
                .child(
                    div()
                        .relative()
                        .child(self.editor.clone())
                        .children(placeholder),
                )
                .into_any_element(),
            foot(
                self.live_ref(cx).map(|l| &l.state),
                harness,
                false,
                self.model_pill(can_act, false, squeeze, cx),
                [
                    self.mode_pill(can_act, squeeze, cx),
                    self.effort_pill(can_act, squeeze, cx),
                    self.approvals_pill(self.run_alive(cx), can_act, squeeze, cx),
                ],
                hint,
                foot_action,
                self.foot_room.track(cx.entity_id()),
            ),
        )
        .when(focused, |b| {
            b.border_color(style::accent()).child(chasm_ui::focus_ring(
                style::radius::R10,
                px(3.),
                style::ring().into(),
            ))
        })
        .relative()
        .children(self.completion_menu(focused, window, cx))
        .when(self.mode == Mode::Active, |b| {
            b.drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(style::accent()))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.take_in(attachments::dropped(paths.paths()), window, cx);
                }))
        });

        let context = match self.completing.showing() {
            true if self.completing.entries.is_empty() => EMPTY_MENU_CONTEXT,
            true => MENU_CONTEXT,
            false => CONTEXT,
        };
        div()
            .when(self.mode == Mode::Active, |d| d.key_context(context))
            .on_action(cx.listener(|this, _: &MenuUp, _, cx| this.move_in_menu(false, cx)))
            .on_action(cx.listener(|this, _: &MenuDown, _, cx| this.move_in_menu(true, cx)))
            .on_action(cx.listener(|this, _: &MenuChoose, window, cx| {
                let ix = this.completing.selected;
                this.choose(ix, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuOpen, window, cx| {
                let ix = this.completing.selected;
                this.choose(ix, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteMention, _, cx| {
                if !this.delete_mention(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &MenuClose, _, cx| {
                if let Some(t) = &this.completing.trigger {
                    this.completing.dismissed = Some((t.kind, t.range.start));
                }
                this.close_menu(cx);
            }))
            .on_action(cx.listener(|this, _: &Send, _, cx| this.send(SendMode::Queue, cx)))
            .on_action(cx.listener(|this, _: &Steer, _, cx| this.send(SendMode::Steer, cx)))
            .on_action(cx.listener(|this, _: &CycleAgent, _, cx| {
                if !this.cycle_harness(cx) && !this.cycle_mode(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &RecallBack, _, cx| {
                if !this.recall_step(true, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &RecallForward, _, cx| {
                if !this.recall_step(false, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Stop, _, cx| {
                let running = Turn::of(this.live_ref(cx)).running.is_some();
                let blank =
                    (this.actions.read(cx).draft(this.session)).is_none_or(|d| d.is_blank());
                if running && blank {
                    this.interrupt(cx);
                } else {
                    // The editor's own Escape.
                    cx.propagate();
                }
            }))
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(style::space::S8)
            .px(style::column::GUTTER)
            .pb(style::space::S16)
            .children(self.draft_bar(cx))
            .child(editor_box)
            .into_any_element()
    }

    /// A read-only chat's composer, dimmed and inert (`.apv-comp`): the
    /// draft or a placeholder, and what the session waits on. A click
    /// anywhere in the pane makes the chat the active one.
    pub(super) fn composer_preview(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let squeeze = self.foot_squeeze(self.run_alive(cx), window, cx);
        let live = self.live_ref(cx);
        let running = Turn::of(live).running.is_some();
        let strip = live.and_then(|l| self.task_strip(&l.state, true, cx));
        let waiting = live.map_or(0, |l| l.state.open_requests.len());
        let draft = self
            .actions
            .read(cx)
            .draft(self.session)
            .map(|d| attachments::with_summary(d.text().trim(), d.attachments()))
            .filter(|t| !t.is_empty());
        let status = (waiting > 0).then(|| {
            hint_text(
                if waiting == 1 {
                    "Waiting for you".to_owned()
                } else {
                    format!("{waiting} requests waiting")
                },
                style::wait(),
            )
        });
        let action = if running {
            send_button("stop", "Stop", Some("esc"), false, Press::Idle).child(stop_square())
        } else {
            send_button("send", "Send", Some("↵"), false, Press::Idle)
        };
        let body = div()
            .h(style::r(58.))
            .pt(style::r(11.))
            .px(style::space::S14)
            .pb(style::space::S4)
            .overflow_hidden()
            .ty(style::ty::BODY)
            .text_color(if draft.is_some() {
                style::text()
            } else {
                style::faint()
            })
            .child(SharedString::from(draft.unwrap_or_else(|| {
                format!("Message {}", crate::harness::short_name(self.harness()))
            })));
        div()
            .id("composer-preview")
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .px(style::column::GUTTER)
            .pb(style::space::S16)
            .gap(style::space::S8)
            .opacity(0.55)
            .cursor_pointer()
            .children(strip.map(|s| div().w_full().max_w(style::column::MAX_WIDTH).child(s)))
            .child(composer_box(
                body.into_any_element(),
                foot(
                    live.map(|l| &l.state),
                    self.harness(),
                    true,
                    self.model_pill(false, true, squeeze, cx),
                    [
                        self.mode_pill(false, squeeze, cx),
                        self.effort_pill(false, squeeze, cx),
                        self.approvals_pill(self.run_alive(cx), false, squeeze, cx),
                    ],
                    status,
                    action.into_any_element(),
                    self.foot_room.track(cx.entity_id()),
                ),
            ))
            .into_any_element()
    }

    /// The session's harness; Claude's until the `Index` says.
    /// Whether the session's agent runs now.
    pub(super) fn run_alive(&self, cx: &App) -> bool {
        self.live_ref(cx)
            .is_some_and(|l| matches!(l.state.run, chasm_model::RunState::Running { .. }))
    }

    pub(super) fn harness(&self) -> Harness {
        self.facts.as_ref().map_or(Harness::Claude, |f| f.harness)
    }

    /// Whether a prompt sent while a turn runs can join it.
    fn steers(&self) -> bool {
        self.harness().caps().steer
    }

    /// Whether the agent asks before it runs commands and edits, for a
    /// harness that can switch, and a menu to switch it unless `inert`.
    /// The agent takes it as it starts, so chasmd restarts a running agent
    /// to switch it, once its turn ends: until then the pill shows the
    /// mode in force and the one to come.
    fn approvals_pill(
        &self,
        running: bool,
        enabled: bool,
        squeeze: Squeeze,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let facts = self.facts.as_ref().filter(|f| f.caps().approvals_mode)?;
        let (now, _) = approvals_now(facts, running);
        let text = self.approvals_text(running, cx)?;
        let in_turn = self.in_turn(cx);
        let glyph = match now {
            ApprovalMode::Ask => Icon::Shield,
            ApprovalMode::Skip => Icon::ShieldOff,
        };
        let label = text.shown(squeeze, Squeeze::Approvals).to_owned();
        let name = facts.harness.as_str();
        let tip = SharedString::from(format!(
            "Whether {name} asks before running commands and edits"
        ));
        let pill = div()
            .id("approvals")
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S5)
            .h(style::height::H22)
            .px(style::space::S6)
            .rounded(style::radius::R5)
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(icon(glyph, style::icon::I12).text_color(style::muted()))
            .child(label)
            .child(icon(Icon::ChevronDown, style::r(10.)).text_color(style::faint()))
            .when(enabled, |p| {
                p.cursor_pointer()
                    .hover(|s| s.bg(style::hover()))
                    .tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.approvals_menu = !this.approvals_menu;
                        cx.notify();
                    }))
            });
        let menu = (enabled && self.approvals_menu).then(|| {
            let checked = facts.approvals;
            let row = |mode: ApprovalMode, title: &str, sub: String| MenuItem {
                label: title.to_owned().into(),
                checked: mode == checked,
                enabled: true,
                action: Some(Some(mode)),
                detail: None,
                heading: false,
                icon: None,
                icon_color: None,
                subtitle: Some(sub.into()),
            };
            let mut items = vec![
                MenuItem {
                    label: "Approvals".into(),
                    checked: false,
                    enabled: false,
                    action: None,
                    detail: None,
                    heading: true,
                    icon: None,
                    icon_color: None,
                    subtitle: None,
                },
                row(
                    ApprovalMode::Skip,
                    "Skip approvals",
                    format!("{name} runs commands and edits without asking"),
                ),
                row(
                    ApprovalMode::Ask,
                    "Ask for approvals",
                    "Allow or deny each command and edit".to_owned(),
                ),
            ];
            if running {
                items.push(MenuItem {
                    label: match in_turn {
                        true => format!("Restarts {name} when this turn ends"),
                        false => format!("Restarts {name} to apply"),
                    }
                    .into(),
                    checked: false,
                    enabled: false,
                    action: Some(None),
                    detail: None,
                    heading: false,
                    icon: None,
                    icon_color: None,
                    subtitle: None,
                });
            }
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("approvals-menu")
                            .mb(style::r(4.))
                            .child(menu_panel(
                                &chasm_ui::theme::Palette::dark(),
                                &items,
                                move |mode: Option<ApprovalMode>, _, cx| {
                                    if let Some(mode) = mode {
                                        this.update(cx, |this, cx| this.set_approvals(mode, cx))
                                            .ok();
                                    }
                                },
                                move |_, cx| {
                                    dismiss
                                        .update(cx, |this, cx| {
                                            this.approvals_menu = false;
                                            cx.notify();
                                        })
                                        .ok();
                                },
                            )),
                    ),
            )
            .with_priority(1)
        });
        let note = text.note(squeeze).map(|note| {
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(note.to_owned())
        });
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .child(
                    div()
                        .relative()
                        .child(pill)
                        .children(menu.map(|m| div().absolute().top_0().left_0().child(m))),
                )
                .children(note)
                .into_any_element(),
        )
    }

    /// Whether the agent is in a turn.
    fn in_turn(&self, cx: &App) -> bool {
        self.live_ref(cx)
            .is_some_and(|l| matches!(l.state.turn, chasm_model::TurnState::Running { .. }))
    }

    /// What the approvals pill says, for a harness that can switch.
    pub(super) fn approvals_text(&self, running: bool, cx: &App) -> Option<PillText> {
        let facts = self.facts.as_ref().filter(|f| f.caps().approvals_mode)?;
        let (now, next) = approvals_now(facts, running);
        let (label, short) = match now {
            ApprovalMode::Ask => ("Asks for approvals", "Asks"),
            ApprovalMode::Skip => ("Skips approvals", "Skips"),
        };
        let note = next.map(|next| match (next, self.in_turn(cx)) {
            (ApprovalMode::Ask, true) => "→ asks after this turn",
            (ApprovalMode::Skip, true) => "→ skips after this turn",
            (ApprovalMode::Ask, false) => "→ restarting to ask",
            (ApprovalMode::Skip, false) => "→ restarting to skip",
        });
        Some(PillText {
            label: label.to_owned(),
            short: short.to_owned(),
            note: note.map(str::to_owned),
        })
    }

    /// What the model pill shows, and whether it opens a menu; nothing
    /// for a harness that reports no model and has no choice.
    pub(super) fn model_view(&self, cx: &App) -> Option<(meta::ModelView, bool)> {
        let harness = self.harness();
        let choosable = harness.caps().model_picker && self.facts.is_some();
        let state = self.live_ref(cx).map(|l| &l.state);
        let reported = state.and_then(|s| s.model.clone());
        let chosen = self.facts.as_ref().and_then(|f| f.model.clone());
        let listed = state.map_or(&[][..], |s| &s.models[..]);
        let view = meta::ModelView::of(harness, listed, reported.as_deref(), chosen.as_deref());
        // An agent that lists its own models has no choice until it does.
        let choosable = choosable && (!harness.caps().reported_models || !listed.is_empty());
        (view.now.is_some() || choosable).then_some((view, choosable))
    }

    /// The session's model, with a menu to choose the one its next turns
    /// use if `enabled` and the harness has a choice; the choice the agent
    /// hasn't taken yet follows it, unless `squeeze` drops notes.
    fn model_pill(
        &self,
        enabled: bool,
        inert: bool,
        squeeze: Squeeze,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let harness = self.harness();
        let (view, choosable) = self.model_view(cx)?;
        let state = self.live_ref(cx).map(|l| &l.state);
        let ran = state
            .and_then(|s| s.model_call.as_ref())
            .and_then(|c| c.model.clone());
        let listed = state.map_or(&[][..], |s| &s.models[..]);
        let enabled = enabled && choosable;
        let pill = meta::model_pill(harness, view.now, ran.as_deref(), choosable, inert).when(
            enabled,
            |p| {
                p.cursor_pointer()
                    .hover(|s| s.bg(style::hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model_menu = !this.model_menu;
                        cx.notify();
                    }))
            },
        );
        let menu = (enabled && self.model_menu).then(|| {
            let heading = MenuItem {
                label: harness.display_name().into(),
                checked: false,
                enabled: false,
                action: None,
                detail: None,
                heading: true,
                icon: (harness == Harness::Claude)
                    .then(|| (crate::icons::Icon::Claude.path().into(), 13.)),
                icon_color: Some(style::claude().into()),
                subtitle: None,
            };
            let choice = |id: String, name: String, subtitle: Option<String>| MenuItem {
                label: name.into(),
                checked: view.checked.as_ref() == Some(&id),
                enabled: true,
                action: Some(id),
                detail: None,
                heading: false,
                icon: None,
                icon_color: None,
                subtitle: subtitle.map(Into::into),
            };
            let choices: Vec<_> = if harness.caps().reported_models {
                listed
                    .iter()
                    .map(|m| choice(m.id.clone(), m.name.clone(), m.provider.clone()))
                    .collect()
            } else {
                harness
                    .models()
                    .iter()
                    .map(|m| {
                        choice(
                            m.id.to_owned(),
                            m.name.to_owned(),
                            Some(m.description.to_owned()),
                        )
                    })
                    .collect()
            };
            let items: Vec<_> = std::iter::once(heading).chain(choices).collect();
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div().id("model-menu").mb(style::r(4.)).child(
                            menu_panel(
                                &chasm_ui::theme::Palette::dark(),
                                &items,
                                move |model: String, _, cx| {
                                    this.update(cx, |this, cx| this.set_model(&model, cx)).ok();
                                },
                                move |_, cx| {
                                    dismiss
                                        .update(cx, |this, cx| {
                                            this.model_menu = false;
                                            cx.notify();
                                        })
                                        .ok();
                                },
                            )
                            .described(96.),
                        ),
                    ),
            )
            .with_priority(1)
        });
        let next = (view.next.as_deref())
            .filter(|_| squeeze < Squeeze::Notes)
            .map(|next| {
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(foot::next_note(next))
            });
        Some(
            div()
                .min_w(style::r(foot::model_min(choosable)))
                .flex()
                .items_center()
                .gap(style::space::S6)
                .child(
                    div()
                        .relative()
                        .min_w_0()
                        .child(pill)
                        .children(menu.map(|m| div().absolute().top_0().left_0().child(m))),
                )
                .children(next)
                .into_any_element(),
        )
    }

    /// The session's model as the pill names it, for the pane's header.
    pub fn model_name(&self, cx: &App) -> Option<String> {
        let state = self.live_ref(cx).map(|l| &l.state);
        let reported = state.and_then(|s| s.model.clone());
        let listed = state.map_or(&[][..], |s| &s.models[..]);
        let chosen = self.facts.as_ref().and_then(|f| f.model.clone());
        meta::ModelView::of(
            self.harness(),
            listed,
            reported.as_deref(),
            chosen.as_deref(),
        )
        .now
    }

    /// Asks chasmd to make the agent use `model` from its next turn on.
    fn set_model(&mut self, model: &str, cx: &mut Context<Self>) {
        self.model_menu = false;
        let action = Action::SetModel {
            session: self.session,
            model: model.to_owned(),
        };
        self.hub.update(cx, |hub, _| hub.act(action));
        cx.notify();
    }

    /// Asks chasmd to make the agent ask for approvals, or not.
    fn set_approvals(&mut self, mode: ApprovalMode, cx: &mut Context<Self>) {
        self.approvals_menu = false;
        // Sent also when the Index has it already: it may not have the
        // choice this one undoes yet.
        let action = Action::SetApprovals {
            session: self.session,
            mode,
        };
        self.hub.update(cx, |hub, _| hub.act(action));
        cx.notify();
    }

    /// A conflict with the draft chasmd has, or why something failed.
    fn draft_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let actions = self.actions.read(cx);
        let session = self.session;
        if let Some(theirs) = actions.draft(session).and_then(|d| d.conflict()) {
            let preview = attachments::with_summary(
                theirs.text.lines().next().unwrap_or(""),
                &theirs.attachments,
            );
            return Some(
                bar(style::wait())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(SharedString::from(format!(
                                "This draft changed elsewhere: “{preview}”"
                            ))),
                    )
                    .child(link("keep-mine", "Keep mine").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.actions.update(cx, |a, cx| a.keep_mine(session, cx))
                        },
                    )))
                    .child(link("take-theirs", "Use theirs").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.actions.update(cx, |a, cx| a.take_theirs(session, cx))
                        },
                    )))
                    .into_any_element(),
            );
        }
        let message = actions.notice(session).map(str::to_owned).or_else(|| {
            actions
                .draft(session)
                .and_then(|d| d.error())
                .map(|e| format!("The draft isn't saved: {e}"))
        })?;
        Some(
            bar(style::fail())
                .child(div().flex_1().min_w_0().child(SharedString::from(message)))
                .child(
                    link("dismiss", "Dismiss").on_click(cx.listener(move |this, _, _, cx| {
                        this.actions
                            .update(cx, |a, cx| a.dismiss_notice(session, cx))
                    })),
                )
                .into_any_element(),
        )
    }
}

fn bar(tone: gpui::Rgba) -> Div {
    div()
        .w_full()
        .max_w(style::r(752.))
        .flex()
        .items_center()
        .gap(style::r(12.))
        .px(style::r(10.))
        .py(style::r(6.))
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::alpha(tone, 0.4))
        .bg(style::alpha(tone, 0.08))
        .ty(style::ty::LABEL)
        .text_color(style::text2())
}

fn link(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .text_color(style::accent())
        .cursor_pointer()
        .hover(|s| s.text_color(style::strong()))
        .child(label)
}

/// The composer's frame (`.cbox`): what it edits or shows, then its foot.
fn composer_box(body: AnyElement, foot: Div) -> Div {
    div()
        .w_full()
        .max_w(style::column::MAX_WIDTH)
        .flex()
        .flex_col()
        .relative()
        .border_1()
        .border_color(style::edge())
        .rounded(style::radius::R10)
        .bg(style::panel())
        .child(body)
        .child(foot)
}

/// The composer's foot (`.cfoot`): the session's model and its other
/// `settings`, its context, a hint, then its button. An `inert` foot opens
/// no tooltips.
#[allow(clippy::too_many_arguments)]
fn foot(
    state: Option<&LiveState>,
    harness: Harness,
    inert: bool,
    model: Option<AnyElement>,
    settings: [Option<AnyElement>; 3],
    hint: Option<AnyElement>,
    action: AnyElement,
    room: impl IntoElement,
) -> Div {
    div()
        .h(style::height::H30)
        .pl(style::space::S14)
        .pr(style::space::S12)
        .pb(style::space::S4)
        .flex()
        .items_center()
        .gap(style::space::S14)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .whitespace_nowrap()
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .overflow_hidden()
                .children(model)
                .children(settings.into_iter().flatten())
                .child(room),
        )
        .children(state.and_then(|s| meta::context_ring(s, harness, inert)))
        .children(hint)
        .child(action)
}

/// The approvals mode in force, and the one to come while a running
/// agent hasn't taken it.
fn approvals_now(
    facts: &super::facts::Facts,
    running: bool,
) -> (ApprovalMode, Option<ApprovalMode>) {
    match facts.run_approvals {
        Some(was) if running => (was, Some(facts.approvals)),
        _ => (facts.approvals, None),
    }
}

fn hint_text(text: impl Into<SharedString>, tone: gpui::Rgba) -> AnyElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .text_color(tone)
        .child(text.into())
        .into_any_element()
}

/// Stop's square (`.sendb .sq`).
fn stop_square() -> Div {
    div()
        .size(style::space::S8)
        .rounded(style::radius::R1_5)
        .bg(style::text())
}

/// Whether the composer's button acts on a click, and how it looks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    /// Takes the pointer; the caller attaches the click.
    Live,
    /// Looks ready, with its key, but takes no click: nothing to send yet,
    /// or a preview.
    Idle,
    /// Dimmed and without its key.
    Dimmed,
}

impl Press {
    fn when(live: bool) -> Self {
        if live { Press::Live } else { Press::Dimmed }
    }
}

/// The composer's main button (`.sendb`), with its key. `primary` fills it
/// with the accent.
fn send_button(
    id: &'static str,
    label: &'static str,
    key: Option<&'static str>,
    primary: bool,
    press: Press,
) -> gpui::Stateful<Div> {
    let live = press == Press::Live;
    let key = key.filter(|_| press != Press::Dimmed);
    div()
        .id(id)
        .flex_none()
        .flex()
        .flex_row_reverse()
        .items_center()
        .gap(style::space::S7)
        .h(style::height::H24)
        .pl(style::space::S10)
        .pr(if key.is_some() {
            style::space::S5
        } else {
            style::space::S10
        })
        .rounded(style::radius::R6)
        .border_1()
        .ty(style::ty::LABEL)
        .map(|b| {
            if primary {
                let lit = style::mix(style::strong(), 0.08, style::accent());
                b.bg(style::accent())
                    .border_color(style::accent())
                    .text_color(style::on_accent())
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(live, |b| b.hover(|s| s.bg(lit).border_color(lit)))
            } else {
                b.bg(style::panel2())
                    .border_color(style::edge())
                    .text_color(style::text())
                    .when(live, |b| b.hover(|s| s.bg(style::hover())))
            }
        })
        .when(press == Press::Dimmed, |b| b.opacity(0.6))
        .when(live, |b| b.cursor_pointer())
        .children(key.map(|k| kbd(k, if primary { Cap::OnAccent } else { Cap::Fill })))
        .child(label)
}

/// A command's row (`.acr`): its name, the query's letters in it marked,
/// with what its arguments are, its description, and where it is from.
fn command_row(
    command: &chasm_model::AgentCommand,
    harness: Harness,
    hits: &[usize],
    lit: bool,
) -> Div {
    let prefix = command.kind.prefix(harness);
    let offset = prefix.chars().count();
    let shown: Vec<usize> = hits.iter().map(|h| h + offset).collect();
    let name = format!("{prefix}{}", command.name);
    let (tag, color) = command_tag(command);
    menu_row(lit)
        .child(
            div()
                .flex_none()
                .flex()
                .items_baseline()
                .min_w(style::r(150.))
                .ty(style::ty::CODE)
                .text_color(style::text())
                .child(marked(&name, &shown, &[]))
                .children(command.argument_hint.clone().map(|hint| {
                    div()
                        .ml(style::r(7.))
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(hint)
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if lit { style::text2() } else { style::muted() })
                .children(command.description.clone()),
        )
        .children(tag.map(|tag| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(style::r(17.))
                .px(style::space::S6)
                .border_1()
                .border_color(color.map_or(style::edge(), |c| style::mix(c, 0.35, style::edge())))
                .rounded(style::radius::R9)
                .ty(style::ty::MICRO)
                .text_color(color.unwrap_or(style::faint()))
                .child(tag)
        }))
}

/// A file's or directory's row: its icon, its path with the query's
/// letters marked, how git sees it changed and when, and a chevron into a
/// directory.
fn file_row(path: &str, hits: &[usize], change: Option<&crate::files::Changed>, lit: bool) -> Div {
    let dir = path.ends_with('/');
    let base = path.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1);
    let dir_chars = path[..base].chars().count();
    let dims: Vec<usize> = (0..dir_chars).collect();
    let (letter, color, ago) = match change {
        Some(c) if c.added => ("A", style::run(), c.modified),
        Some(c) => ("M", style::wait(), c.modified),
        None => ("", style::faint(), None),
    };
    menu_row(lit)
        .child(
            icon(
                if dir { Icon::Folder } else { Icon::File },
                style::icon::I13,
            )
            .flex_none()
            .text_color(if dir { style::muted() } else { style::faint() }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .ty(style::ty::CODE)
                .text_color(style::text())
                .child(marked(
                    path,
                    hits,
                    &dims
                        .iter()
                        .map(|&i| (i, if lit { style::text2() } else { style::muted() }))
                        .collect::<Vec<_>>(),
                )),
        )
        .when(change.is_some(), |row| {
            row.child(
                div()
                    .flex_none()
                    .w(style::r(10.))
                    .text_center()
                    .ty(style::ty::CAPTION.mono())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(letter),
            )
            .child(
                div()
                    .flex_none()
                    .min_w(style::r(22.))
                    .text_right()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .children(ago.map(since)),
            )
        })
        .when(dir, |row| {
            row.child(
                icon(Icon::ChevronRight, style::icon::I11)
                    .flex_none()
                    .text_color(style::faint()),
            )
        })
}

/// A menu row's box: 28 px, its selection the menu's.
fn menu_row(lit: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S10)
        .h(style::r(28.))
        .px(style::space::S8)
        .rounded(style::radius::R5)
        .cursor_pointer()
        .text_color(style::text2())
        .when(lit, |row| row.bg(style::sel()).text_color(style::text()))
}

/// `text` with the characters at `hits` in the accent, bold, and those
/// at `colored` in their color.
fn marked(text: &str, hits: &[usize], colored: &[(usize, gpui::Rgba)]) -> StyledText {
    let mut runs: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    for (n, (at, c)) in text.char_indices().enumerate() {
        let hit = hits.contains(&n);
        let color = colored.iter().find(|(i, _)| *i == n).map(|(_, c)| *c);
        if !hit && color.is_none() {
            continue;
        }
        let style = HighlightStyle {
            color: Some(
                if hit {
                    style::accent()
                } else {
                    color.unwrap_or(style::text())
                }
                .into(),
            ),
            font_weight: hit.then_some(FontWeight::SEMIBOLD),
            ..HighlightStyle::default()
        };
        let range = at..at + c.len_utf8();
        match runs.last_mut() {
            Some((last, s)) if last.end == at && *s == style => last.end = range.end,
            _ => runs.push((range, style)),
        }
    }
    StyledText::new(SharedString::from(text.to_owned())).with_highlights(runs)
}

/// A heading over a section of the menu (`.mh`): a name, or a directory
/// as code.
fn menu_heading(text: &str, code: bool, first: bool) -> Div {
    let heading = div()
        .flex_none()
        .flex()
        .px(style::space::S8)
        .pt(if first { style::r(3.) } else { style::r(7.) })
        .pb(style::space::S4)
        .text_color(style::muted());
    if code {
        heading
            .ty(style::ty::CAPTION.mono())
            .opacity(0.8)
            .child(text.to_owned())
    } else {
        heading
            .ty(style::ty::CAPTION)
            .font_weight(FontWeight::MEDIUM)
            .child(text.to_owned())
    }
}

/// Why the menu has no choices, with what was typed as code.
fn empty_title(before: &str, code: &str, after: &str) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .font_weight(FontWeight::MEDIUM)
        .text_color(style::text2())
        .child(before.to_owned())
        .when(!code.is_empty(), |d| {
            d.child(
                div()
                    .ty(style::ty::CODE)
                    .text_color(style::text())
                    .child(code.to_owned()),
            )
        })
        .child(after.to_owned())
}

/// A path in the footer, as code.
fn code_text(text: &str) -> Div {
    div()
        .flex_none()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .child(text.to_owned())
}

/// Keys and what they do, in the footer (`.kh`).
fn key_hint(keys: &[&str], label: Option<&str>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .children(keys.iter().map(|k| kbd(k.to_string(), Cap::Outline)))
        .children(label.map(str::to_owned))
}

/// A command's tag, where it is from, and its color.
fn command_tag(command: &chasm_model::AgentCommand) -> (Option<String>, Option<gpui::Rgba>) {
    use chasm_model::{CommandKind, CommandSource};
    if command.kind == CommandKind::Agent {
        return (Some("agent".into()), Some(style::wait()));
    }
    let skill = command.kind == CommandKind::Skill;
    let (tag, color) = match &command.source {
        Some(CommandSource::Project) => (Some("project".into()), Some(style::accent())),
        Some(CommandSource::User) => (Some("user".into()), Some(style::merged())),
        Some(CommandSource::Plugin { name }) => (Some(name.clone()), Some(style::run())),
        Some(CommandSource::Synced) => (Some("claude.ai".into()), None),
        Some(CommandSource::BuiltIn) => (Some("built-in".into()), None),
        None => (None, None),
    };
    match tag {
        Some(tag) if skill => (Some(format!("{tag} skill")), color),
        None if skill => (Some("skill".into()), color),
        tag => (tag, color),
    }
}

/// Where the footer says a command is from.
fn command_source(command: &chasm_model::AgentCommand, harness: &str) -> String {
    use chasm_model::{CommandKind, CommandSource};
    if command.kind == CommandKind::Agent {
        return format!("A subagent {harness} can hand work to");
    }
    if command.kind == CommandKind::Skill {
        return match &command.source {
            Some(CommandSource::Project) => "A skill of this project".into(),
            Some(CommandSource::User) => "A skill of your own configuration".into(),
            Some(CommandSource::Plugin { name }) => format!("A skill of the {name} plugin"),
            Some(CommandSource::Synced) => "A skill synced from claude.ai".into(),
            Some(CommandSource::BuiltIn) => format!("A skill built into {harness}"),
            None => format!("A skill of {harness}"),
        };
    }
    match &command.source {
        Some(CommandSource::Project) => "Defined in this project".into(),
        Some(CommandSource::User) => "Defined in your own configuration".into(),
        Some(CommandSource::Plugin { name }) => format!("From the {name} plugin"),
        Some(CommandSource::Synced) => "Synced from claude.ai".into(),
        Some(CommandSource::BuiltIn) => format!("Built into {harness}"),
        None => format!("From {harness}"),
    }
}

/// How long ago `at` was, briefly: `now`, `5m`, `3h`, `2d`.
fn since(at: std::time::SystemTime) -> String {
    let minutes = at.elapsed().map_or(0, |d| d.as_secs() / 60);
    match minutes {
        0 => "now".into(),
        m if m < 60 => format!("{m}m"),
        m if m < 1440 => format!("{}h", m / 60),
        m => format!("{}d", m / 1440),
    }
}

/// Whether `token` names something there is: a command or agent the
/// agent has, or a file or directory of `listing`, the worktree's paths
/// and the session's directory in it.
pub(super) fn known_mention(
    token: &mentions::Token,
    harness: Harness,
    commands: &[chasm_model::AgentCommand],
    listing: Option<&(crate::files::Paths, String)>,
) -> bool {
    match token {
        mentions::Token::Command(typed) => mentions::has_command(commands, typed, harness),
        mentions::Token::Agent(name) => mentions::has_agent(commands, name),
        mentions::Token::Path(path) => {
            listing.is_some_and(|(l, inside)| l.contains(&completion::mentioned(path, inside)))
        }
    }
}
