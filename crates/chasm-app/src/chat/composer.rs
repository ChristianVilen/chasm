//! The composer under the dock: the session's draft in an editor, and what
//! sending it does now. Enter sends, or queues while a turn runs; ⌘Enter
//! steers the running turn; Esc in an empty composer interrupts it.
//!
//! A `/` starting the prompt, or an `@` starting a word, opens a menu of
//! the agent's commands or the worktree's files ([`completion`]). While it
//! shows, ↑ and ↓ move in it, Tab and Enter choose, and Esc closes it.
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
    AnyElement, App, BoxShadow, Context, Div, Entity, ExternalPaths, Focusable, FontWeight,
    KeyBinding, MouseButton, ScrollHandle, SharedString, Task, Window, actions, anchored, deferred,
    div, font, point, prelude::*, px, relative,
};

use super::completion::{self, Choice, Kind, Trigger};
use super::recall;
use super::ui::{Cap, kbd};
use super::{ChatView, Mode};
use super::{attachments, meta};
use crate::actions::{Actions, Busy};
use crate::files::FileIndex;
use crate::icons::{Icon, icon};
use crate::style;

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
        MenuClose
    ]
);

const CONTEXT: &str = "Composer";
/// The composer's context while its completion menu shows.
const MENU_CONTEXT: &str = "Composer Completion";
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
    ]);
    // After the composer's, so these win while the menu shows.
    let menu = Some("Completion > Editor");
    cx.bind_keys([
        KeyBinding::new("up", MenuUp, menu),
        KeyBinding::new("ctrl-p", MenuUp, menu),
        KeyBinding::new("down", MenuDown, menu),
        KeyBinding::new("ctrl-n", MenuDown, menu),
        KeyBinding::new("tab", MenuChoose, menu),
        KeyBinding::new("enter", MenuChoose, menu),
        KeyBinding::new("escape", MenuClose, menu),
    ]);
}

/// The composer's completion menu.
#[derive(Default)]
pub(super) struct Completing {
    /// The word being completed, while the menu is open.
    trigger: Option<Trigger>,
    pub(super) choices: Vec<Choice>,
    pub(super) selected: usize,
    /// The word whose menu Esc closed, by its kind and start: it stays
    /// closed until the caret leaves the word.
    dismissed: Option<(Kind, usize)>,
    scroll: ScrollHandle,
    /// The kind and query the choices are for. Until they are for the
    /// word's, choosing does nothing.
    answered: Option<(Kind, String)>,
    /// Counts file searches; only the latest one's answer shows.
    search: u64,
    _searching: Option<Task<()>>,
}

impl Completing {
    pub(super) fn showing(&self) -> bool {
        self.trigger.is_some() && !self.choices.is_empty()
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
        font_size: style::size::S13_5,
        line_height: style::size::S13_5 * style::size::LINE_HEIGHT,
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
            editor.set_style(editor_style(), cx);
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
            menu.choices.clear();
            menu.answered = None;
        }
        let query = found.query.clone();
        let kind = found.kind;
        menu.trigger = Some(found);
        match kind {
            Kind::Command => {
                let choices = self
                    .live_ref(cx)
                    .map(|l| completion::commands(&l.state.commands, &query))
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
        if paths.len() <= SEARCH_INLINE {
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
        choices: Vec<Choice>,
        cx: &mut Context<Self>,
    ) {
        let menu = &mut self.completing;
        menu.selected = menu.selected.min(choices.len().saturating_sub(1));
        menu.choices = choices;
        menu.answered = Some(answers);
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        let menu = &mut self.completing;
        menu._searching = None;
        menu.answered = None;
        if menu.trigger.take().is_some() || !menu.choices.is_empty() {
            menu.choices.clear();
            cx.notify();
        }
    }

    /// The menu's choices changed under it: the agent's commands, the
    /// worktree's files, or which worktree it is.
    pub(super) fn choices_changed(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.completing.kind() == Some(kind) {
            self.complete(true, cx);
        }
    }

    /// The worktree whose files `@` completes, and the session's directory
    /// relative to it.
    fn files_root(&self) -> Option<(PathBuf, String)> {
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
        let len = menu.choices.len();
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

    /// Puts the choice at `ix` in the draft in place of the word.
    fn choose(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(choice) = self.completing.choices.get(ix).cloned() {
            let answered = self.completing.answered.clone();
            self.put(choice, answered, window, cx);
        }
    }

    /// Puts `choice`, one of the choices `answered`, in the draft in place
    /// of the word, if they still answer it.
    fn put(
        &mut self,
        choice: Choice,
        answered: Option<(Kind, String)>,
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
        self.editor.update(cx, |editor, cx| {
            let (range, insert, caret) = choice.accept(editor.text(), &trigger, &inside);
            editor.replace_range(range, &insert, cx);
            editor.select_range(caret..caret, cx);
            editor.focus_handle(cx).focus(window, cx);
        });
    }

    /// The completion menu above the composer, while it has choices and
    /// the composer has focus. Choosing with the pointer leaves the focus
    /// in the editor.
    fn completion_menu(&self, focused: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = &self.completing;
        if !focused || !menu.showing() {
            return None;
        }
        let c = chasm_ui::theme::Palette::dark();
        let width = self
            .editor
            .read(cx)
            .bounds()
            .map_or(px(560.), |b| b.size.width);
        let name_width = match menu.kind() {
            Some(Kind::Command) => px(180.),
            _ => px(240.),
        };
        let rows = menu.choices.iter().enumerate().map(|(ix, choice)| {
            let (name, detail) = choice.label();
            let lit = ix == menu.selected;
            let agent =
                matches!(choice, Choice::Command(c) if c.kind == chasm_model::CommandKind::Agent);
            div()
                .id(("completion", ix))
                .flex_none()
                .h(px(chasm_ui::menu::ROW_HEIGHT))
                .flex()
                .items_center()
                .gap(style::space::S12)
                .px(style::space::S8)
                .rounded(style::radius::R5)
                .cursor_pointer()
                .text_color(c.text)
                .when(lit, |row| row.bg(c.menu_selected))
                .child(
                    div()
                        .flex_none()
                        .max_w(name_width)
                        .truncate()
                        .child(SharedString::from(name)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(style::size::S11_5)
                        .text_color(if lit { c.muted } else { c.faint })
                        .children(detail.map(SharedString::from)),
                )
                .when(agent, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(style::size::S11_5)
                            .text_color(c.faint)
                            .child("agent"),
                    )
                })
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.completing.selected != ix {
                        this.completing.selected = ix;
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, {
                    let choice = choice.clone();
                    let answered = menu.answered.clone();
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.put(choice.clone(), answered.clone(), window, cx);
                    })
                })
        });
        let panel = chasm_ui::menu::panel(&c)
            .id("completion-menu")
            .w(width)
            .max_h(px(chasm_ui::menu::ROW_HEIGHT * 8.5))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .mb(px(6.))
            // The editor keeps the focus when the pointer misses a row.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
            })
            .children(rows);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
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
                .px(px(10.))
                .pt(px(10.))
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
            && !self.completing.showing();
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
        // A steer needs a turn to land in; without one it is a prompt.
        let mode = match (mode, turn.running) {
            (SendMode::Steer, None) => SendMode::Queue,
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
        } else if turn.running.is_some() && !empty {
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
                .top(px(11.))
                .left(style::space::S14)
                .text_size(style::size::S13_5)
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
                    (Some(_), None) => "Queue a follow-up, or steer with ⌘↵".into(),
                    (None, None) => {
                        format!("Message {}", crate::harness::short_name(harness)).into()
                    }
                })
        });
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
                self.model_pill(can_act, false, cx),
                [
                    self.mode_pill(can_act, cx),
                    self.effort_pill(can_act, cx),
                    self.approvals_pill(self.run_alive(cx), can_act, cx),
                ],
                hint,
                foot_action,
            ),
        )
        .when(focused, |b| {
            b.border_color(style::accent()).shadow(vec![ring()])
        })
        .relative()
        .children(self.completion_menu(focused, cx))
        .when(self.mode == Mode::Active, |b| {
            b.drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(style::accent()))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.take_in(attachments::dropped(paths.paths()), window, cx);
                }))
        });

        let context = if self.completing.showing() {
            MENU_CONTEXT
        } else {
            CONTEXT
        };
        div()
            .when(self.mode == Mode::Active, |d| d.key_context(context))
            .on_action(cx.listener(|this, _: &MenuUp, _, cx| this.move_in_menu(false, cx)))
            .on_action(cx.listener(|this, _: &MenuDown, _, cx| this.move_in_menu(true, cx)))
            .on_action(cx.listener(|this, _: &MenuChoose, window, cx| {
                let ix = this.completing.selected;
                this.choose(ix, window, cx);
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
    pub(super) fn composer_preview(&self, cx: &Context<Self>) -> AnyElement {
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
            .h(px(58.))
            .pt(px(11.))
            .px(style::space::S14)
            .pb(style::space::S4)
            .overflow_hidden()
            .text_size(style::size::S13_5)
            .line_height(relative(style::size::LINE_HEIGHT))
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
                    self.model_pill(false, true, cx),
                    [
                        self.mode_pill(false, cx),
                        self.effort_pill(false, cx),
                        self.approvals_pill(self.run_alive(cx), false, cx),
                    ],
                    status,
                    action.into_any_element(),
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

    /// Whether the agent asks before it runs commands and edits, for a
    /// harness that can switch, and a menu to switch it unless `inert`.
    /// The agent takes it as it starts, so chasmd restarts a running agent
    /// to switch it, once its turn ends: until then the pill shows the
    /// mode in force and the one to come.
    fn approvals_pill(
        &self,
        running: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let facts = self.facts.as_ref().filter(|f| f.caps().approvals_mode)?;
        let (now, next) = match facts.run_approvals {
            Some(was) if running => (was, Some(facts.approvals)),
            _ => (facts.approvals, None),
        };
        let in_turn = self
            .live_ref(cx)
            .is_some_and(|l| matches!(l.state.turn, chasm_model::TurnState::Running { .. }));
        let (glyph, label) = match now {
            ApprovalMode::Ask => (Icon::Shield, "Asks for approvals"),
            ApprovalMode::Skip => (Icon::ShieldOff, "Skips approvals"),
        };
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
            .text_size(style::size::S12)
            .text_color(style::muted())
            .child(icon(glyph, style::icon::I12).text_color(style::muted()))
            .child(label)
            .child(icon(Icon::ChevronDown, 10.).text_color(style::faint()))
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
                    .child(div().id("approvals-menu").mb(px(4.)).child(menu_panel(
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
                    ))),
            )
            .with_priority(1)
        });
        let note = next.map(|next| {
            div()
                .flex_none()
                .text_size(style::size::S11_5)
                .text_color(style::faint())
                .child(match (next, in_turn) {
                    (ApprovalMode::Ask, true) => "→ asks after this turn",
                    (ApprovalMode::Skip, true) => "→ skips after this turn",
                    (ApprovalMode::Ask, false) => "→ restarting to ask",
                    (ApprovalMode::Skip, false) => "→ restarting to skip",
                })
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

    /// The session's model, with a menu to choose the one its next turns
    /// use if `enabled` and the harness has a choice; the choice the agent
    /// hasn't taken yet follows it. Nothing for a harness that reports no
    /// model and has no choice.
    fn model_pill(&self, enabled: bool, inert: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let harness = self.harness();
        let choosable = harness.caps().model_picker && self.facts.is_some();
        let state = self.live_ref(cx).map(|l| &l.state);
        let reported = state.and_then(|s| s.model.clone());
        let ran = state
            .and_then(|s| s.model_call.as_ref())
            .and_then(|c| c.model.clone());
        let chosen = self.facts.as_ref().and_then(|f| f.model.clone());
        let view = meta::ModelView::of(harness, reported.as_deref(), chosen.as_deref());
        if view.now.is_none() && !choosable {
            return None;
        }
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
            let items: Vec<_> = std::iter::once(heading)
                .chain(harness.models().iter().map(|m| MenuItem {
                    label: m.name.into(),
                    checked: view.checked == Some(m.id),
                    enabled: true,
                    action: Some(m.id),
                    detail: None,
                    heading: false,
                    icon: None,
                    icon_color: None,
                    subtitle: Some(m.description.into()),
                }))
                .collect();
            let this = cx.entity().downgrade();
            let dismiss = this.clone();
            deferred(
                anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div().id("model-menu").mb(px(4.)).child(
                            menu_panel(
                                &chasm_ui::theme::Palette::dark(),
                                &items,
                                move |model: &'static str, _, cx| {
                                    this.update(cx, |this, cx| this.set_model(model, cx)).ok();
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
        let next = view.next.map(|next| {
            div()
                .flex_none()
                .text_size(style::size::S11_5)
                .text_color(style::faint())
                .child(format!("→ {next} from the next turn"))
        });
        Some(
            div()
                .min_w_0()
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
        let reported = self.live_ref(cx).and_then(|l| l.state.model.clone());
        let chosen = self.facts.as_ref().and_then(|f| f.model.clone());
        meta::ModelView::of(self.harness(), reported.as_deref(), chosen.as_deref()).now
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
        .max_w(px(752.))
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(10.))
        .py(px(6.))
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::alpha(tone, 0.4))
        .bg(style::alpha(tone, 0.08))
        .text_size(style::size::S12)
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
) -> Div {
    div()
        .h(style::height::H30)
        .pl(style::space::S14)
        .pr(style::space::S12)
        .pb(style::space::S4)
        .flex()
        .items_center()
        .gap(style::space::S14)
        .text_size(style::size::S11_5)
        .text_color(style::faint())
        .whitespace_nowrap()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .children(model)
                .children(settings.into_iter().flatten()),
        )
        .children(state.and_then(|s| meta::context_ring(s, harness, inert)))
        .children(hint)
        .child(action)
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

/// The glow around the focused composer (`--ring`, 3 px).
fn ring() -> BoxShadow {
    BoxShadow {
        color: style::ring().into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(3.),
        inset: false,
    }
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
        .text_size(style::size::S12)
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
