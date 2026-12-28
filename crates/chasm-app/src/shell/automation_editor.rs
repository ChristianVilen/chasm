//! The editor of an automation, in the place of its page: the fields of a
//! [`Draft`], which it saves with chasmd and keeps to what is saved there
//! meanwhile. The shell holds it while something in it is unsaved, also
//! while another page shows.

use std::cell::Cell;
use std::rc::Rc;

use chasm_editor::{Editor, EditorEvent as TextEvent, EditorStyle};
use chasm_model::{Harness, ModelOption};
use chasm_protocol::{
    ActResult, Action, ActionId, AppConfig, AutomationChange, AutomationDetail, AutomationPlace,
    AutomationRow, Created, FetchBody, FetchError, FetchReq, HarnessRow, ProjectId, Rejection,
    Repeat, cron_words,
};
use chasm_ui::menu::MenuItem;
use chrono::Local;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyBinding, ScrollHandle, SharedString, Stateful, Subscription, Window, actions,
    canvas, div, point, prelude::*, px,
};

use super::automation_draft::{Agent, Draft, Elsewhere, Kind, Part, Unit, words};
use crate::actions::draft::describe;
use crate::chat::ui;
use crate::hosts::{HostId, HostRegistry};
use crate::icons::{Icon, icon};
use crate::pickers::{self, On, effort, harness, mode, model, with_menu};
use crate::sheet::{Look, button as sheet_button, kbd as sheet_kbd, sheet, title};
use crate::sidebar::automations::{tile, when};
use crate::sidebar::now_ms;
use crate::style::{self, Typed as _};
use crate::sync::SyncHub;

actions!(
    automation_editor,
    [
        Save,
        Leave,
        NextField,
        PreviousField,
        Nothing,
        Dismiss,
        Confirm
    ]
);

const KEY_CONTEXT: &str = "AutomationEditor";
/// Around the fields of one line.
const LINE_CONTEXT: &str = "AutomationLine";
const DISCARD_CONTEXT: &str = "DiscardAutomationChanges";

/// Bound after the editor's own keys, so that these win in its fields.
pub fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new(chasm_editor::secondary!("enter"), Save, ctx),
            KeyBinding::new("escape", Leave, ctx),
            KeyBinding::new("tab", NextField, ctx),
            KeyBinding::new("shift-tab", PreviousField, ctx),
        ]);
    }
    let line = format!("{LINE_CONTEXT} > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", Nothing, Some(line.as_str())),
        KeyBinding::new("shift-enter", Nothing, Some(line.as_str())),
        KeyBinding::new("escape", Dismiss, Some(DISCARD_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(DISCARD_CONTEXT)),
    ]);
}

/// What the editor asks of the shell.
pub(super) enum Event {
    /// The automation is gone.
    Deleted,
    /// It is done with, whatever is in it.
    Closed,
    /// Nothing is left to save.
    Saved(Box<AutomationRow>),
    /// It moved to the machine, where it is the row.
    Moved(HostId, Box<AutomationRow>),
    /// To ask before what is unsaved is dropped.
    AskToDiscard,
}

/// A project its runs can work in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProjectChoice {
    pub id: ProjectId,
    pub name: String,
    pub git: bool,
    pub home: bool,
    pub root: String,
    /// What its profile can start there, and what its last new chat ran.
    pub harnesses: Vec<HarnessRow>,
    pub last_harness: Option<Harness>,
    /// Its repository on GitHub.
    pub url: Option<String>,
}

/// A machine it can run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MachineChoice {
    pub host: HostId,
    pub name: String,
    /// Why it can't be chosen now, as what follows its name.
    pub away: Option<String>,
    pub projects: Vec<ProjectChoice>,
}

/// `there`, the projects of another machine, with those first that `project`
/// is there, and how many those are.
fn alike(project: Option<&ProjectChoice>, there: &[ProjectChoice]) -> (Vec<ProjectChoice>, usize) {
    let Some(project) = project else {
        return (there.to_vec(), 0);
    };
    let url = |p: &ProjectChoice| Some(p.url.as_ref()?.trim_end_matches('/').to_lowercase());
    let kin = |p: &ProjectChoice| (p.git, p.home) == (project.git, project.home);
    let same =
        |p: &ProjectChoice| kin(p) && (p.home || (url(p).is_some() && url(p) == url(project)));
    let named = |p: &ProjectChoice| {
        kin(p)
            && p.name.eq_ignore_ascii_case(&project.name)
            // Known to be another repository.
            && !(url(p).is_some() && url(project).is_some())
    };
    let known = there.iter().any(same);
    let (mut first, rest): (Vec<_>, Vec<_>) =
        (there.iter()).partition(|p| if known { same(p) } else { named(p) });
    let known = first.len();
    first.extend(rest);
    (first.into_iter().cloned().collect(), known)
}

/// What the shell knows that the editor shows or acts on.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Told {
    /// The automation as the `Index` has it.
    pub row: Option<AutomationRow>,
    /// Why nothing can be saved now.
    pub offline: Option<String>,
    pub machine: String,
    pub projects: Vec<ProjectChoice>,
    /// Every machine, this one among them.
    pub machines: Vec<MachineChoice>,
    pub config: Option<AppConfig>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Harness,
    Model,
    Effort,
    Mode,
    Machine,
    Project,
    Place,
    Unit,
}

pub(super) struct AutomationEditor {
    draft: Draft,
    hub: Entity<SyncHub>,
    host: HostId,
    told: Told,
    name: Entity<Editor>,
    time: Entity<Editor>,
    every: Entity<Editor>,
    cron: Entity<Editor>,
    prompt: Entity<Editor>,
    /// The models its agent lists, and the one its settings name; whose they
    /// are, once asked for.
    models: (Vec<ModelOption>, Option<String>),
    asked: Option<(HostId, String, Harness)>,
    menu: Option<Menu>,
    /// The draft as it was sent, until chasmd answers.
    saving: Option<Draft>,
    /// Why chasmd didn't take it.
    refused: Option<String>,
    /// What was changed elsewhere since it opened.
    elsewhere: Elsewhere,
    /// Asking chasmd for the automation as it is now, which the `Index` had
    /// at this change when it was asked.
    fetching: Option<Option<ActionId>>,
    deleted: bool,
    scroll: ScrollHandle,
    /// Brings the field the keys are in into view, once.
    reveal: Rc<Cell<bool>>,
    /// Brings the prompt's caret into view, once.
    follow_caret: Rc<Cell<bool>>,
    focus: FocusHandle,
    /// The field that had the keys last.
    last: FocusHandle,
    rows: [FocusHandle; ROWS],
    _edits: Vec<Subscription>,
}

const ROWS: usize = 6;

impl EventEmitter<Event> for AutomationEditor {}

impl Focusable for AutomationEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.last.clone()
    }
}

fn line_style() -> EditorStyle {
    chasm_ui::theme::Palette::current().inline_editor_style(style::ty::UI)
}

fn cron_style() -> EditorStyle {
    chasm_ui::theme::Palette::current().inline_editor_style(style::ty::CODE.mono())
}

fn prompt_style() -> EditorStyle {
    EditorStyle {
        // It grows with its text, and the page scrolls.
        grow_rows: Some((6, usize::MAX)),
        ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::BODY)
    }
}

impl AutomationEditor {
    pub(super) fn new(
        draft: Draft,
        hub: Entity<SyncHub>,
        told: Told,
        cx: &mut Context<Self>,
    ) -> Self {
        let host = hub.read(cx).host().clone();
        let field = |text: &str, style: fn() -> EditorStyle, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut editor = chasm_ui::theme::editor(text, move |_| style(), cx);
                editor.set_tab_stop();
                editor
            })
        };
        let name = field(&draft.name, line_style, cx);
        let time = field(&draft.schedule.time, line_style, cx);
        let every = field(&draft.schedule.every, line_style, cx);
        let cron = field(&draft.schedule.cron, cron_style, cx);
        let prompt = field(&draft.prompt, prompt_style, cx);
        prompt.update(cx, |editor, _| editor.continue_lists());
        let edits = [&name, &time, &every, &cron, &prompt]
            .map(|editor| cx.subscribe(editor, Self::typed))
            .into();
        let last = name.read(cx).focus_handle(cx);
        let mut this = Self {
            draft,
            hub,
            host,
            told,
            name,
            time,
            every,
            cron,
            prompt,
            models: Default::default(),
            asked: None,
            menu: None,
            saving: None,
            refused: None,
            elsewhere: Elsewhere::default(),
            fetching: None,
            deleted: false,
            scroll: ScrollHandle::new(),
            reveal: Rc::default(),
            follow_caret: Rc::default(),
            focus: cx.focus_handle(),
            last,
            rows: std::array::from_fn(|_| cx.focus_handle().tab_index(0).tab_stop(false)),
            _edits: edits,
        };
        this.ask_models(cx);
        this
    }

    /// Asks the machine chosen for the models of the agent chosen.
    fn ask_models(&mut self, cx: &mut Context<Self>) {
        let host = self.draft.to.as_ref().unwrap_or(&self.host).clone();
        let harness = self.draft.agent.harness;
        let Some(cwd) = self.project().map(|p| p.root.clone()) else {
            return;
        };
        let about = Some((host, cwd.clone(), harness));
        if self.asked == about {
            return;
        }
        self.models = Default::default();
        self.asked.clone_from(&about);
        let hub = about.as_ref().and_then(|(host, ..)| {
            let reg = HostRegistry::global(cx).read(cx);
            Some(reg.entry(host)?.hub().clone())
        });
        let Some(hub) = hub else { return };
        let me = cx.weak_entity();
        hub.update(cx, |hub, _| {
            let what = FetchReq::StartModels { harness, cwd };
            hub.fetch_then(what, me, move |this: &mut Self, _, body, cx| {
                if this.asked != about {
                    return;
                }
                match body {
                    Ok(FetchBody::StartModels { models, default }) => {
                        this.models = (models, default)
                    }
                    // Asked again with what the shell tells next.
                    _ => this.asked = None,
                }
                cx.notify();
            })
        });
    }

    pub(super) fn draft(&self) -> &Draft {
        &self.draft
    }

    /// Whether leaving it would lose something.
    pub(super) fn unsaved(&self) -> bool {
        self.saving.is_some() || self.draft.dirty()
    }

    /// Whether it is being moved to another machine.
    pub(super) fn moves(&self) -> bool {
        self.saving.as_ref().is_some_and(|sent| sent.to.is_some())
    }

    /// Takes what the shell knows now. An automation changed since is asked
    /// for again, and one the `Index` has no longer is looked up, as another
    /// profile may have it.
    pub(super) fn tell(&mut self, told: Told, cx: &mut Context<Self>) {
        if self.told == told {
            return;
        }
        self.told = told;
        self.ask_models(cx);
        self.check(cx);
        cx.notify();
    }

    /// Asks for the automation if the draft isn't of its last change.
    pub(super) fn check(&mut self, cx: &mut Context<Self>) {
        if self.told.row.is_some() {
            self.deleted = false;
        }
        let current = (self.told.row.as_ref()).is_some_and(|row| row.rev == self.draft.rev());
        if !current && self.saving.is_none() && !self.deleted {
            self.fetch(cx);
        }
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        if self.fetching.is_some() || self.told.offline.is_some() {
            return;
        }
        fn listed(told: &Told) -> Option<ActionId> {
            told.row.as_ref().map(|row| row.rev)
        }
        self.fetching = Some(listed(&self.told));
        let what = FetchReq::Automation {
            automation: self.draft.id.clone(),
            before: None,
            limit: 1,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, |this: &mut Self, _, body, cx| {
                let asked = this.fetching.take();
                match body {
                    Ok(FetchBody::Automation { automation }) => this.rebase(&automation, cx),
                    Err(FetchError::NotFound {}) => {
                        this.deleted = true;
                        cx.emit(Event::Deleted);
                    }
                    _ => {}
                }
                // Changed again since it was asked for.
                if asked != Some(listed(&this.told)) {
                    this.check(cx);
                }
                cx.notify();
            })
        });
    }

    fn rebase(&mut self, detail: &AutomationDetail, cx: &mut Context<Self>) {
        self.deleted = false;
        if self.saving.is_some() || detail.row.rev == self.draft.rev() {
            return;
        }
        let Elsewhere { taken, kept } = self.draft.rebase(detail);
        let add = |to: &mut Vec<Part>, parts: Vec<Part>| {
            for part in parts {
                if !to.contains(&part) {
                    to.push(part);
                }
            }
        };
        add(&mut self.elsewhere.kept, kept);
        self.elsewhere.kept.retain(|p| self.draft.changes(*p));
        self.refused = None;
        add(&mut self.elsewhere.taken, taken);
        self.elsewhere
            .taken
            .retain(|p| !self.elsewhere.kept.contains(p));
        self.show_draft(cx);
        self.ask_models(cx);
    }

    /// Puts the draft's texts in their fields, where they differ.
    fn show_draft(&mut self, cx: &mut Context<Self>) {
        let form = &self.draft.schedule;
        for (editor, text) in [
            (&self.name, &self.draft.name),
            (&self.time, &form.time),
            (&self.every, &form.every),
            (&self.cron, &form.cron),
            (&self.prompt, &self.draft.prompt),
        ] {
            editor.update(cx, |editor, cx| {
                if editor.text() != text {
                    editor.replace_all(text, cx);
                }
            });
        }
    }

    fn typed(&mut self, editor: Entity<Editor>, event: &TextEvent, cx: &mut Context<Self>) {
        let is_prompt = editor == self.prompt;
        match event {
            TextEvent::Edited => {}
            TextEvent::SelectionChanged(_) if is_prompt => {
                return self.follow_caret.set(true);
            }
            _ => return,
        }
        let text = editor.read(cx).text().to_owned();
        if is_prompt {
            self.follow_caret.set(true);
            self.draft.prompt = text;
        } else {
            // Pasted lines, in a field of one.
            if text.contains(['\n', '\r']) {
                let line = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
                return editor.update(cx, |e, cx| e.replace_all(&line, cx));
            }
            let form = &mut self.draft.schedule;
            *match () {
                _ if editor == self.name => &mut self.draft.name,
                _ if editor == self.time => &mut form.time,
                _ if editor == self.every => &mut form.every,
                _ => &mut form.cron,
            } = text;
        }
        self.edited(cx);
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.refused = None;
        self.elsewhere.kept.retain(|p| self.draft.changes(*p));
        cx.notify();
    }

    fn toggle(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        cx.notify();
    }

    /// Why the draft can't be saved now, if it holds something to save.
    pub(super) fn held_back(&self) -> Option<String> {
        if self.deleted {
            let name = self.draft.saved_name();
            return Some(format!("“{name}” was deleted, so this can't be saved."));
        }
        if let Some(why) = &self.told.offline {
            return Some(format!("{why}. What you changed stays here until it is."));
        }
        if self.draft.to.is_some() {
            let Some(to) = self.target() else {
                return Some("The app doesn't have the machine chosen any more.".into());
            };
            if let Some(away) = &to.away {
                return Some(format!("{} {away}.", to.name));
            }
        }
        if self.draft.changes(Part::Project)
            && let Some(why) = self.held()
        {
            let what = match self.draft.to {
                Some(_) => "It can't be moved",
                None => "Its project can't be changed",
            };
            return Some(format!("{what} while {why}."));
        }
        self.draft.problem()
    }

    /// The machine it is to move to.
    fn target(&self) -> Option<&MachineChoice> {
        let to = self.draft.to.as_ref()?;
        self.told.machines.iter().find(|m| m.host == *to)
    }

    /// Why it has to stay where it is now: while that is so, its worktree or
    /// folder is there.
    fn held(&self) -> Option<&'static str> {
        self.told.row.as_ref()?.stays_while()
    }

    fn can_save(&self) -> bool {
        self.saving.is_none() && self.held_back().is_none() && self.draft.dirty()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if !self.can_save() {
            return;
        }
        let prompt = self.prompt.read(cx).text_to_send();
        if prompt != self.draft.prompt {
            self.draft.prompt = prompt.to_owned();
            self.show_draft(cx);
        }
        let Some(change) = self.draft.change() else {
            return;
        };
        if let Some(to) = self.draft.to.clone() {
            return self.move_to(to, change, cx);
        }
        let action = Action::ChangeAutomation {
            automation: self.draft.id.clone(),
            base: Some(self.draft.rev()),
            change: Box::new(change),
        };
        self.refused = None;
        self.saving = Some(self.draft.clone());
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, me, |this: &mut Self, _: ActionId, result, cx| {
                this.answered(result, cx)
            })
        });
        cx.notify();
    }

    fn move_to(&mut self, to: HostId, change: AutomationChange, cx: &mut Context<Self>) {
        // One changed since is taken in first.
        let row = (self.told.row.as_ref()).filter(|row| row.rev == self.draft.rev());
        let Some(row) = row else {
            return;
        };
        let settings = Box::new(change.applied(row, self.draft.saved_prompt()));
        self.refused = None;
        self.saving = Some(self.draft.clone());
        let me = cx.weak_entity();
        let there = to.clone();
        // Told outside of the registry's own update, which whoever hears of
        // it reads.
        let done = move |answer, cx: &mut Context<HostRegistry>| {
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| this.moved(there, answer, cx));
            });
        };
        let (id, hosts) = (self.draft.id.clone(), (self.host.clone(), to));
        HostRegistry::global(cx).update(cx, |reg, cx| {
            reg.move_automation(id, hosts, settings, done, cx);
        });
        cx.notify();
    }

    fn moved(
        &mut self,
        to: HostId,
        answer: Result<Box<AutomationRow>, String>,
        cx: &mut Context<Self>,
    ) {
        let sent = self.saving.take();
        match answer {
            Ok(row) if sent.as_ref() == Some(&self.draft) => cx.emit(Event::Moved(to, row)),
            // What was typed since stays here to be copied.
            Ok(_) => self.deleted = true,
            Err(why) => {
                self.refused = Some(why);
                self.check(cx);
            }
        }
        cx.notify();
    }

    fn answered(&mut self, result: ActResult, cx: &mut Context<Self>) {
        let Some(sent) = self.saving.take() else {
            return;
        };
        cx.notify();
        match result {
            ActResult::Done {
                created: Some(Created::Automation { automation }),
                ..
            } => {
                self.draft.saved(&sent, &automation);
                self.elsewhere = Elsewhere::default();
                if !self.draft.dirty() {
                    return cx.emit(Event::Saved(automation));
                }
                self.show_draft(cx);
            }
            ActResult::Done { .. } => {}
            ActResult::Rejected { reason } => match reason {
                Rejection::NotFound {} => self.deleted = true,
                // What is there now is taken in, and Save tries again.
                Rejection::AutomationChanged {} => {
                    self.refused =
                        Some("Not saved: it was changed outside this editor meanwhile.".into());
                    return self.fetch(cx);
                }
                reason => self.refused = Some(format!("Not saved: {}.", describe(&reason))),
            },
        }
        // The `Index` may have moved on while it was saved.
        self.check(cx);
    }

    /// Esc and Cancel: closes what is open in it, else itself, asking
    /// first if something is unsaved.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for field in self.fields() {
            let has_keys = field.read(cx).focus_handle(cx).is_focused(window);
            if has_keys && field.update(cx, |e, cx| e.dismiss(window, cx)) {
                return;
            }
        }
        if self.menu.take().is_some() {
            return cx.notify();
        }
        self.cancel(cx);
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        // What was sent can't be taken back, and the answer is near.
        if self.saving.is_some() && self.told.offline.is_none() {
            return;
        }
        cx.emit(match self.draft.dirty() {
            true => Event::AskToDiscard,
            false => Event::Closed,
        });
    }

    fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            return cx.propagate();
        }
        match forward {
            true => window.focus_next(cx),
            false => window.focus_prev(cx),
        }
        self.reveal.set(true);
        cx.notify();
    }

    fn fields(&self) -> [&Entity<Editor>; 5] {
        [
            &self.name,
            &self.time,
            &self.every,
            &self.cron,
            &self.prompt,
        ]
    }

    fn note_focus(&mut self, window: &Window, cx: &App) {
        if let Some(field) = (self.fields().iter())
            .map(|field| field.read(cx).focus_handle(cx))
            .find(|handle| handle.is_focused(window))
        {
            self.last = field;
        }
    }
}

/// `el`, which Tab stops at and marks while the keyboard is on it.
fn stop(el: Stateful<Div>) -> Stateful<Div> {
    el.tab_index(0)
        .focus_visible(|s| s.border_color(style::accent()))
}

fn target(el: Stateful<Div>, id: &'static str) -> Stateful<Div> {
    el.debug_selector(move || id.into())
        .relative()
        .children(crate::dev_control::maybe_target(|| id))
}

/// A box that shows a value and opens a menu.
fn select(
    id: &'static str,
    mark: Option<AnyElement>,
    label: SharedString,
    open: bool,
    enabled: bool,
) -> Stateful<Div> {
    let control = target(div().id(id), id)
        .h(style::r(28.))
        .max_w(style::r(260.))
        .pl(style::r(10.))
        .pr(style::r(8.))
        .flex()
        .items_center()
        .gap(style::r(8.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(if open { style::accent() } else { style::edge() })
        .bg(style::panel_low())
        .ty(style::ty::LABEL)
        .text_color(style::text())
        .children(mark)
        .child(div().flex_1().min_w_0().truncate().child(label));
    if enabled {
        stop(control).child(icon(Icon::ChevronDown, style::icon::I11).text_color(style::faint()))
    } else {
        control.opacity(0.6)
    }
}

/// The frame of a text field.
fn field_box(id: &'static str, focused: bool) -> Div {
    div()
        .debug_selector(move || id.into())
        .relative()
        .children(crate::dev_control::maybe_target(|| id))
        .px(style::r(10.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(if focused {
            style::accent()
        } else {
            style::edge()
        })
        .bg(style::panel_low())
}

fn note(text: impl Into<SharedString>) -> Div {
    div()
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(text.into())
}

fn wrong(text: impl Into<SharedString>) -> Div {
    note(text).text_color(style::fail())
}

fn controls() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(style::space::S8)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
}

/// The next runs of `repeat` in words, the first at `first`.
fn next_runs(repeat: &Repeat, first: i64, now: i64) -> String {
    let next = format!("next run {}", when(first, now));
    match repeat.next_after(first, first, &Local) {
        Some(then) => format!("{next}, then {}", when(then, now)),
        None => next,
    }
}

impl AutomationEditor {
    fn line(
        &self,
        id: &'static str,
        editor: &Entity<Editor>,
        width: Option<f32>,
        window: &Window,
        cx: &App,
    ) -> Div {
        let focused = editor.read(cx).focus_handle(cx).is_focused(window);
        let editor = editor.clone();
        field_box(id, focused)
            .key_context(LINE_CONTEXT)
            .h(style::r(28.))
            .flex()
            .items_center()
            .map(|d| match width {
                Some(width) => d.flex_none().w(style::r(width)),
                None => d.w_full(),
            })
            .child(div().flex_1().min_w_0().child(editor))
    }

    /// A part of the page: what it is of, and its controls. Tab goes on
    /// from it after a click in it, and brings it into view.
    fn row(&self, at: usize, label: &'static str, last: bool, body: Div) -> Div {
        let (scroll, reveal) = (self.scroll.clone(), self.reveal.clone());
        let handle = self.rows[at].clone();
        div()
            .relative()
            .track_focus(&self.rows[at])
            .py(style::space::S14)
            .flex()
            .flex_wrap()
            .gap_x(style::space::S20)
            .gap_y(style::space::S8)
            .when(!last, |d| d.border_b_1().border_color(style::border()))
            .child(
                div()
                    .flex_none()
                    .w(style::r(120.))
                    .pt(style::r(5.))
                    .ty(style::ty::UI)
                    .text_color(style::text())
                    .child(label),
            )
            .child(
                body.flex_1()
                    .min_w(style::r(280.))
                    .flex()
                    .flex_col()
                    .gap(style::space::S8),
            )
            .child(
                canvas(
                    move |bounds, window, cx| {
                        if !reveal.get() || !handle.contains_focused(window, cx) {
                            return;
                        }
                        reveal.set(false);
                        scroll_to(&scroll, bounds, window);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    fn schedule(&self, window: &Window, cx: &Context<Self>) -> Div {
        let form = &self.draft.schedule;
        let segment = |id: SharedString, label: &'static str, on: bool| {
            let selector = id.clone();
            let named = id.clone();
            stop(div().id(id))
                .debug_selector(move || selector.to_string())
                .relative()
                .children(crate::dev_control::maybe_target(|| named.to_string()))
                .h(style::r(24.))
                .px(style::r(10.))
                .flex()
                .items_center()
                .rounded(style::radius::R5)
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .ty(style::ty::LABEL)
                .text_color(if on { style::text() } else { style::muted() })
                .when(on, |d| d.bg(style::sel()))
                .hover(|s| s.text_color(style::text()))
                .child(label)
        };
        let group = || {
            div()
                .flex()
                .flex_wrap()
                .gap(style::r(2.))
                .p(style::r(1.))
                .rounded(style::radius::R7)
                .border_1()
                .border_color(style::edge())
                .bg(style::panel_low())
        };
        let kinds = group().children(Kind::ALL.into_iter().map(|(kind, label)| {
            let id = format!(
                "automation-every-{}",
                label.to_lowercase().replace(' ', "-")
            );
            segment(id.into(), label, form.kind == kind).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.draft.schedule.choose(kind);
                    this.show_draft(cx);
                    this.edited(cx);
                },
            ))
        }));
        let at = || {
            let time = self.line("automation-time", &self.time, Some(72.), window, cx);
            controls().child("at").child(time)
        };
        let fields = match form.kind {
            Kind::Daily | Kind::Weekdays => at(),
            Kind::Weekly => {
                const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                let days = group().children(DAYS.into_iter().enumerate().map(|(n, day)| {
                    let id = format!("automation-day-{}", day.to_lowercase());
                    segment(id.into(), day, form.days[n]).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.draft.schedule.days[n] ^= true;
                            this.edited(cx);
                        },
                    ))
                }));
                controls().child(days).child(at())
            }
            Kind::Interval => {
                let mut units = vec![Unit::Minutes, Unit::Hours, Unit::Days];
                if form.unit == Unit::Seconds {
                    units.insert(0, Unit::Seconds);
                }
                let now = form.unit;
                let open = self.menu == Some(Menu::Unit);
                let unit = with_menu(
                    select("automation-unit", None, now.word().into(), open, true),
                    plain_menu("automation-unit-menu"),
                    true,
                    open,
                    || {
                        let item =
                            |unit: Unit| MenuItem::action(unit.word(), unit).checked(unit == now);
                        units.into_iter().map(item).collect()
                    },
                    |this: &mut Self, on, cx| {
                        this.chose(Menu::Unit, on, cx, |this, unit, _| {
                            this.draft.schedule.unit = unit;
                        })
                    },
                    cx,
                );
                let every = self.line("automation-interval", &self.every, Some(56.), window, cx);
                controls().child("every").child(every).child(unit)
            }
            Kind::Cron => {
                let cron = self.line("automation-cron", &self.cron, Some(180.), window, cx);
                controls()
                    .child(cron)
                    .child("minute · hour · day · month · weekday")
            }
        };
        let says = match form.repeat() {
            Err(why) => wrong(why),
            Ok(repeat) => {
                let row = self.told.row.as_ref();
                let now = now_ms();
                let next = match () {
                    _ if row.is_some_and(|row| row.paused.is_some()) => Some("paused".to_owned()),
                    // Its clock may be in another time zone.
                    _ if matches!(repeat, Repeat::Cron { .. })
                        && !self.draft.to.as_ref().unwrap_or(&self.host).is_local() =>
                    {
                        let to = self.target().map_or(&self.told.machine, |m| &m.name);
                        Some(format!("{to}'s local time"))
                    }
                    _ if self.draft.reschedules() => (repeat.next_after(now, now, &Local))
                        .map(|first| next_runs(&repeat, first, now)),
                    _ => (row.and_then(|row| row.next_ms))
                        .map(|first| next_runs(&repeat, first, now)),
                };
                // One with no words would repeat the field above it.
                let worded = match &repeat {
                    Repeat::Cron { cron } => cron_words(cron).is_some(),
                    Repeat::Every { .. } => true,
                };
                // Several days and times wrap.
                let words = worded.then(|| {
                    div()
                        .max_w_full()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(style::text())
                        .child(SharedString::from(repeat.words()))
                });
                let next = next.map(|next| match worded {
                    true => format!("· {next}"),
                    false => crate::fmt::capitalised(&next),
                });
                div()
                    .debug_selector(|| "automation-schedule".into())
                    .flex()
                    .flex_wrap()
                    .gap_x(style::space::S4)
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .children(words)
                    .children(next.map(SharedString::from))
            }
        };
        div()
            .child(div().flex().child(kinds))
            .child(fields)
            .child(says)
    }

    /// Carries out what a menu of its own was told.
    fn chose<A>(
        &mut self,
        menu: Menu,
        on: On<A>,
        cx: &mut Context<Self>,
        choose: impl FnOnce(&mut Self, A, &mut Context<Self>),
    ) {
        match on {
            On::Toggle => self.toggle(menu, cx),
            On::Dismiss => {
                self.menu = None;
                cx.notify();
            }
            On::Choose(value) => {
                self.menu = None;
                choose(self, value, cx);
                self.edited(cx);
            }
        }
    }

    fn project(&self) -> Option<&ProjectChoice> {
        let projects = match &self.draft.to {
            Some(_) => &self.target()?.projects,
            None => &self.told.projects,
        };
        projects.iter().find(|p| p.id == self.draft.project)
    }

    /// The projects of the machine chosen, and how many of the first are the
    /// one it works in now.
    fn projects(&self, to: Option<&MachineChoice>) -> (Vec<ProjectChoice>, usize) {
        let Some(to) = to else {
            return (self.told.projects.clone(), 0);
        };
        let saved = self.told.row.as_ref().map(|row| &row.project);
        let now = self.told.projects.iter().find(|p| Some(&p.id) == saved);
        alike(now, &to.projects)
    }

    fn choose_machine(&mut self, host: HostId, cx: &mut Context<Self>) {
        let to = Some(host).filter(|host| *host != self.host);
        if self.draft.to == to {
            return;
        }
        let there = (self.told.machines.iter()).find(|m| Some(&m.host) == to.as_ref());
        let (projects, known) = self.projects(there);
        let project = (projects.into_iter().take(known).next()).map(|p| p.id);
        self.draft.choose_machine(to, project);
        self.project_changed(cx);
    }

    fn project_changed(&mut self, cx: &mut Context<Self>) {
        if self.project().is_some_and(|p| !p.git) {
            self.draft.place = AutomationPlace::Checkout;
        }
        self.ask_models(cx);
    }

    fn runs_on(&self, cx: &Context<Self>) -> Div {
        let chosen = self.draft.to.as_ref().unwrap_or(&self.host);
        let named = (self.told.machines.iter()).find(|m| m.host == *chosen);
        let machine = named.map_or(&self.told.machine, |m| &m.name);
        let open = self.menu == Some(Menu::Machine);
        // One chosen before the run began can be taken back.
        let stays = self.held().filter(|_| self.draft.to.is_none());
        let control = select(
            "automation-machine",
            None,
            machine.clone().into(),
            open,
            stays.is_none(),
        );
        let machines = with_menu(
            control,
            plain_menu("automation-machine-menu"),
            stays.is_none(),
            open,
            || {
                let item = |m: &MachineChoice| {
                    let item = MenuItem::action(m.name.clone(), m.host.clone())
                        .checked(m.host == *chosen)
                        .enabled(m.away.is_none() || m.host == self.host);
                    match &m.away {
                        Some(why) => item.subtitle(crate::fmt::capitalised(why)),
                        None => item,
                    }
                };
                self.told.machines.iter().map(item).collect()
            },
            |this: &mut Self, on, cx| {
                this.chose(Menu::Machine, on, cx, |this, host, cx| {
                    this.choose_machine(host, cx)
                })
            },
            cx,
        );
        // Its worktree or folder is in the project it began in. One chosen
        // before the run began can be taken back.
        let saved = self.told.row.as_ref().map(|row| &row.project);
        let held = stays.filter(|_| saved == Some(&self.draft.project));
        let name = match self.project() {
            Some(project) => project.name.as_str(),
            None if self.draft.project.0.is_empty() => "Choose a project",
            None => "Another project",
        };
        let open = self.menu == Some(Menu::Project);
        let control = select(
            "automation-project",
            None,
            name.to_owned().into(),
            open,
            held.is_none(),
        );
        let now = self.draft.project.clone();
        let projects = with_menu(
            control,
            pickers::Menu {
                filter: Some("Filter projects"),
                ..plain_menu("automation-project-menu")
            },
            held.is_none(),
            open,
            || {
                let item = |p: &ProjectChoice| {
                    MenuItem::action(p.name.clone(), p.id.clone()).checked(p.id == now)
                };
                let (projects, _) = self.projects(self.target());
                projects.iter().map(item).collect()
            },
            |this: &mut Self, on, cx| {
                this.chose(Menu::Project, on, cx, |this, project, cx| {
                    if this.draft.project == project {
                        return;
                    }
                    this.draft.project = project;
                    this.project_changed(cx);
                })
            },
            cx,
        );
        let on = match chosen.is_local() {
            true => {
                "It runs even when Chasm is closed, and after sleep if a run was missed.".into()
            }
            false => format!("{machine} runs it, even when this machine is asleep."),
        };
        let on = match &self.draft.to {
            Some(_) => format!("{on} Its earlier runs and their chats are deleted."),
            None => on,
        };
        let arrow = icon(Icon::ChevronRight, style::icon::I11).text_color(style::faint());
        div()
            .child(controls().child(machines).child(arrow).child(projects))
            .children(stays.map(|why| {
                let what = match held {
                    Some(_) => "The machine and project",
                    None => "The machine",
                };
                note(format!("{what} can't be changed while {why}."))
            }))
            .child(note(on))
    }

    fn working_copy(&self, cx: &Context<Self>) -> Div {
        const PLACES: [(AutomationPlace, &str); 2] = [
            (AutomationPlace::Checkout, "Main checkout"),
            (AutomationPlace::Worktree, "New worktree each run"),
        ];
        let now = self.draft.place;
        let label = PLACES[usize::from(now == AutomationPlace::Worktree)].1;
        let open = self.menu == Some(Menu::Place);
        let place = with_menu(
            select("automation-place", None, label.into(), open, true),
            plain_menu("automation-place-menu"),
            true,
            open,
            || {
                let item = |(place, label): (AutomationPlace, &'static str)| {
                    MenuItem::action(label, place).checked(place == now)
                };
                PLACES.into_iter().map(item).collect()
            },
            |this: &mut Self, on, cx| {
                this.chose(Menu::Place, on, cx, |this, place, _| {
                    this.draft.place = place
                })
            },
            cx,
        );
        let does = match now {
            AutomationPlace::Checkout => "Runs work in the project's own folder.",
            AutomationPlace::Worktree => {
                "A worktree without changes is removed after its run. One with changes waits for \
                 you, and holds up the next run."
            }
        };
        div().child(controls().child(place)).child(note(does))
    }

    fn agent(&self, cx: &Context<Self>) -> Div {
        let (agent, config) = (&self.draft.agent, self.told.config.as_ref());
        let (runs, project) = (agent.harness, self.project());
        let picker = |of: Menu, id, mark, shape, label: SharedString, items: Vec<_>| {
            let (open, enabled) = (self.menu == Some(of), !items.is_empty());
            with_menu(
                select(id, mark, label, open, enabled),
                pickers::Menu {
                    below: true,
                    ..shape
                },
                enabled,
                open,
                || items,
                move |this: &mut Self, on, cx| {
                    this.chose(of, on, cx, |this, agent, cx| {
                        this.draft.agent = agent;
                        this.ask_models(cx);
                    })
                },
                cx,
            )
        };
        let offer = harness::Offer {
            rows: project.map_or(&[], |p| &p.harnesses),
            order: config.and_then(|c| c.agent_order.as_deref()),
            last: project.and_then(|p| p.last_harness),
            project: project.map(|p| p.name.as_str()),
        };
        let mut harnesses = offer.items(runs, |h| self.draft.agent_on(h));
        if harnesses.len() == 1 {
            harnesses.clear();
        }

        let (listed, default) = (&self.models.0, self.models.1.as_deref());
        let chosen = agent.model.as_deref();
        let view = model::ModelView::of(listed, None, chosen, None);
        let with_model = |model| Agent {
            model,
            ..agent.clone()
        };
        let mut models = Vec::new();
        if !listed.is_empty() || chosen.is_some() {
            let hide_older = config.is_some_and(|c| c.hides_older_models(runs));
            let unset = MenuItem::action(model::DEFAULT_MODEL, with_model(None));
            models.extend([model::heading(runs), unset.checked(chosen.is_none())]);
            let checked = view.checked.as_deref();
            models.extend(model::items(runs, listed, hide_older, checked, |id| {
                with_model(Some(id))
            }));
        }

        let next = model::next(runs, listed, chosen.or(default));
        let with_effort = |effort| Agent {
            effort,
            ..agent.clone()
        };
        let mut efforts = Vec::new();
        let offered = effort::offered(runs, next, !listed.is_empty()).unwrap_or_default();
        let effort = agent.effort.as_deref();
        if !offered.is_empty() || effort.is_some() {
            let unset = MenuItem::action(effort::text(None).label, with_effort(None));
            efforts.extend([
                MenuItem::heading(effort::HEADING),
                unset.checked(effort.is_none()),
            ]);
            efforts.extend(effort::items(offered, effort, None, |e| {
                with_effort(Some(e))
            }));
        }

        let configured = config.and_then(|c| c.default_modes.get(&runs).copied());
        let now = (agent.mode).or_else(|| mode::starts_in(runs, configured, None));
        let mut modes = mode::items(
            runs,
            now,
            None,
            |_| None,
            |mode| Agent {
                mode: Some(mode),
                ..agent.clone()
            },
        );
        if !modes.is_empty() {
            modes.insert(0, MenuItem::heading(mode::HEADING));
        }

        let mark = Some(harness_mark(runs));
        let name = runs.display_name().into();
        let model = view.now.unwrap_or_else(|| model::DEFAULT_MODEL.into());
        div().child(
            controls()
                .child(picker(
                    Menu::Harness,
                    "automation-harness",
                    mark,
                    harness::MENU,
                    name,
                    harnesses,
                ))
                .child(picker(
                    Menu::Model,
                    "automation-model",
                    None,
                    model::MENU,
                    model.into(),
                    models,
                ))
                .when(!efforts.is_empty(), |d| {
                    let label = effort::text(effort).label.into();
                    d.child(picker(
                        Menu::Effort,
                        "automation-effort",
                        None,
                        effort::MENU,
                        label,
                        efforts,
                    ))
                })
                .when_some(now.filter(|_| !modes.is_empty()), |d, now| {
                    let label = mode::mode_label(now).into();
                    d.child(picker(
                        Menu::Mode,
                        "automation-mode",
                        None,
                        mode::MENU,
                        label,
                        modes,
                    ))
                }),
        )
    }

    fn prompt(&self, window: &Window, cx: &App) -> Div {
        let (scroll, follow) = (self.scroll.clone(), self.follow_caret.clone());
        let prompt = self.prompt.clone();
        let focused = prompt.read(cx).focus_handle(cx).is_focused(window);
        let caret = canvas(
            move |_, window, cx| {
                if !focused || !follow.replace(false) {
                    return;
                }
                let editor = prompt.read(cx);
                if let Some(at) = editor.offset_bounds(editor.selected_range().end) {
                    scroll_to(&scroll, at, window);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0();
        div()
            .child(
                field_box("automation-prompt", focused)
                    .py(style::space::S8)
                    .child(self.prompt.clone())
                    .child(caret),
            )
            .child(note(
                "What each run's agent is told, besides the recent results and how to report one. \
                 Say here what is worth your attention.",
            ))
    }

    fn header(&self) -> Div {
        let Elsewhere { taken, kept } = &self.elsewhere;
        let updated = (!taken.is_empty()).then(|| {
            let what = words(taken);
            let (was, new) = match taken.as_slice() {
                [_] => ("was", "one shows"),
                _ => ("were", "ones show"),
            };
            format!(
                "The {what} {was} just changed outside this editor, for example by an agent. \
                 The new {new} here."
            )
        });
        let replaced = (!kept.is_empty()).then(|| {
            let what = words(kept);
            let was = if kept.len() == 1 { "was" } else { "were" };
            format!(
                "The {what} {was} also changed outside this editor, for example by an agent. \
                 Saving keeps yours."
            )
        });
        let news: Vec<String> = updated.into_iter().chain(replaced).collect();
        div()
            .flex_none()
            .px(style::space::S20)
            .pt(style::space::S12)
            .pb(style::space::S10)
            .flex()
            .flex_col()
            .gap(style::space::S5)
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .min_h(style::height::H26)
                    .flex()
                    .items_center()
                    .gap(style::space::S9)
                    .child(tile(22., style::icon::I14))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .ty(style::ty::TITLE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::strong())
                            .child(SharedString::from(format!(
                                "Edit “{}”",
                                self.draft.saved_name()
                            ))),
                    ),
            )
            .child(note("Changes apply from the next run."))
            .when(!news.is_empty(), |d| {
                d.child(
                    note(news.join(" "))
                        .debug_selector(|| "automation-elsewhere".into())
                        // Only what Save would replace is the user's to weigh.
                        .when(!kept.is_empty(), |d| d.text_color(style::wait())),
                )
            })
    }

    fn footer(&self, cx: &Context<Self>) -> Div {
        let dirty = self.draft.dirty();
        let (says, color) = match (&self.refused, self.held_back()) {
            _ if self.saving.is_some() => match &self.told.offline {
                Some(why) => (format!("{why}. It is saved once it is."), style::wait()),
                None if self.moves() => ("Moving it…".to_owned(), style::muted()),
                None => ("Saving…".to_owned(), style::muted()),
            },
            (Some(refused), _) if !self.deleted && self.told.offline.is_none() => {
                (refused.clone(), style::fail())
            }
            (_, Some(why)) if dirty || self.deleted => (why, style::wait()),
            _ if dirty => ("Unsaved changes".into(), style::muted()),
            _ => ("No changes".into(), style::muted()),
        };
        let can_save = self.can_save();
        let cancel = ui::button("automation-cancel", "Cancel", ui::Tone::Secondary, true)
            .child(ui::kbd("esc", ui::Cap::Fill));
        let save =
            ui::button("automation-save", "Save", ui::Tone::Primary, can_save).child(ui::kbd(
                chasm_editor::by_platform!("⌘↵", "Ctrl+↵"),
                ui::Cap::OnAccent,
            ));
        div()
            .flex_none()
            .px(style::space::S20)
            .py(style::space::S12)
            .border_t_1()
            .border_color(style::border())
            .child(
                div()
                    .w_full()
                    .max_w(style::column::MAX_WIDTH)
                    .mx_auto()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .child(
                        div()
                            .debug_selector(|| "automation-status".into())
                            .flex_1()
                            .min_w_0()
                            .ty(style::ty::LABEL)
                            .text_color(color)
                            .child(SharedString::from(says)),
                    )
                    .child(
                        stop(target(cancel, "automation-cancel"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel(cx))),
                    )
                    .child(target(save, "automation-save").when(can_save, |b| {
                        stop(b).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx)))
                    })),
            )
    }
}

fn harness_mark(harness: Harness) -> AnyElement {
    crate::harness::mark(harness, style::icon::I13, style::muted(), 1.).into_any_element()
}

fn plain_menu(id: &'static str) -> pickers::Menu {
    pickers::Menu {
        id,
        filter: None,
        described: None,
        below: true,
    }
}

fn scroll_to(scroll: &ScrollHandle, item: gpui::Bounds<gpui::Pixels>, window: &mut Window) {
    let margin = style::r(24.).to_pixels(window.rem_size());
    let by = crate::settings::scroll_by(item, scroll.bounds(), margin);
    if by != px(0.) {
        let at = scroll.offset();
        let y = (at.y + by).clamp(-scroll.max_offset().y, px(0.));
        scroll.set_offset(point(at.x, y));
        window.request_animation_frame();
    }
}

impl Render for AutomationEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.note_focus(window, cx);
        let git = self.project().is_none_or(|p| p.git);
        let name = div().child(self.line("automation-name", &self.name, None, window, cx));
        let fields = div()
            .w_full()
            .max_w(style::column::MAX_WIDTH)
            .mx_auto()
            .flex()
            .flex_col()
            .py(style::space::S8)
            .child(self.row(0, "Name", false, name))
            .child(self.row(1, "Schedule", false, self.schedule(window, cx)))
            .child(self.row(2, "Runs on", false, self.runs_on(cx)))
            .when(git, |d| {
                d.child(self.row(3, "Working copy", false, self.working_copy(cx)))
            })
            .child(self.row(4, "Agent", false, self.agent(cx)))
            .child(self.row(5, "Prompt", true, self.prompt(window, cx)));
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .debug_selector(|| "automation-editor".into())
            .relative()
            .children(crate::dev_control::maybe_target(|| "automation-editor"))
            .on_action(cx.listener(|this, _: &Save, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &Leave, window, cx| this.leave(window, cx)))
            .on_action(cx.listener(|this, _: &NextField, window, cx| this.step(true, window, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousField, window, cx| this.step(false, window, cx)),
            )
            .on_action(|_: &Nothing, _, _| {})
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.header())
            .child(
                div()
                    .id("automation-fields")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(style::space::S20)
                    .child(fields),
            )
            .child(self.footer(cx))
    }
}

pub(super) enum DiscardEvent {
    Dismissed,
    Confirmed,
}

/// Asks before the unsaved changes to an automation are dropped.
pub(super) struct DiscardChanges {
    pub(super) id: crate::workspace::AutomationKey,
    name: String,
    focus: FocusHandle,
}

impl EventEmitter<DiscardEvent> for DiscardChanges {}

impl DiscardChanges {
    pub(super) fn new(
        id: crate::workspace::AutomationKey,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { id, name, focus }
    }
}

impl Focusable for DiscardChanges {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiscardChanges {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .child(
                sheet_button("discard-automation-cancel", "Keep editing", Look::Quiet)
                    .child(sheet_kbd("esc", Look::Quiet))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DiscardEvent::Dismissed))),
            )
            .child(
                sheet_button("discard-automation-confirm", "Discard", Look::Danger)
                    .child(sheet_kbd("↵", Look::Danger))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DiscardEvent::Confirmed))),
            );
        let asks = format!("Discard your changes to “{}”?", self.name);
        sheet(
            DISCARD_CONTEXT,
            &self.focus,
            window,
            title(&asks, "", cx),
            div(),
            buttons,
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(DiscardEvent::Dismissed)))
        .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(DiscardEvent::Confirmed)))
    }
}
