//! Where a blank session's agent runs, besides where it is: in a new
//! worktree, whose branch and base are two fields in the composer's head,
//! or on a branch that exists or a pull request's. ⌘N turns the fields on
//! and off; the project before them opens a menu of where else the agent
//! can run (the main checkout, another worktree, a branch or pull request
//! picked in [`crate::branch_picker`]), and a chevron after the base one of
//! the branches to start from. Sending creates the
//! worktree with the draft as its agent's first prompt, and the new
//! agent's chat takes over while the setup goes on in it. A branch left
//! empty is named from the prompt by chasmd before the worktree is made,
//! which the head shows, with a way to stop it and keep the draft. With
//! what to check out chosen, no prompt is needed: the agent waits for one.
//!
//! The branch field also takes `#123` or a pull request's URL, which start
//! the agent on that pull request instead.

mod env_hint;

pub use env_hint::SetUpWorktrees;

use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::{ActionId, Harness, SessionId};
use chasm_protocol::{
    Action, CheckoutBranch, FetchBody, FetchError, FetchId, FetchReq, ProjectId, SendMode,
    WorktreeRef,
};
use chasm_ui::float::Floats as _;
use chasm_ui::menu::MenuTrigger as _;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, Focusable, KeyBinding, ScrollHandle,
    SharedString, Window, actions, anchored, deferred, div, prelude::*, px,
};

use super::facts::{Place, ProjectWorktree};
use super::ui::text_button;
use super::{ChatView, Mode};
use crate::actions::worktree::{self, Outcome};
use crate::branch_picker::{Picked, invalid_name};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::sync::Fetched;

actions!(
    launch,
    [
        LaunchDone,
        PickerNext,
        PickerPrevious,
        PickerPick,
        PickerClose,
        OpenLocationMenu,
        OpenBaseMenu,
    ]
);

/// The key context of the branch and base fields.
const CONTEXT: &str = "LaunchField";
/// The key context of the menu's filter.
const PICKER: &str = "LaunchPicker";
/// The entry that opens the picker of branches and pull requests.
const FROM_PICKER: &str = "From branch or PR…";

/// Whether `query` is typed to find the entry [`FROM_PICKER`], not a branch.
fn names_from_picker(query: &str) -> bool {
    let query = query.to_lowercase();
    query.starts_with("from") && FROM_PICKER.to_lowercase().starts_with(&query)
}

/// Rows the menu shows before it scrolls.
const ROWS: f32 = 9.;
const ROW_HEIGHT: f32 = 28.;
/// The most branches the location menu's filter finds.
const BRANCHES_FOUND: usize = 5;

/// Binds the fields' and the menu's keys, over the editor's own: call
/// after [`chasm_editor::init`].
pub fn init(cx: &mut App) {
    let field = format!("{CONTEXT} > Editor");
    for ctx in [Some(CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("enter", LaunchDone, ctx),
            KeyBinding::new("escape", LaunchDone, ctx),
        ]);
    }
    let filter = format!("{PICKER} > Editor");
    let filter = Some(filter.as_str());
    cx.bind_keys([
        KeyBinding::new("down", PickerNext, filter),
        KeyBinding::new("ctrl-n", PickerNext, filter),
        KeyBinding::new("up", PickerPrevious, filter),
        KeyBinding::new("ctrl-p", PickerPrevious, filter),
        KeyBinding::new("enter", PickerPick, filter),
        KeyBinding::new("escape", PickerClose, filter),
    ]);
    // The menus open from the prompt and from the fields beside it.
    for ctx in [Some("Composer > Editor"), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("alt-l", OpenLocationMenu, ctx),
            KeyBinding::new("alt-b", OpenBaseMenu, ctx),
        ]);
    }
}

/// The chat made the worktree's agent: its host shows it.
pub struct WorktreeStarted(pub SessionId);

impl EventEmitter<WorktreeStarted> for ChatView {}

/// The user chose a worktree to run in instead: its host starts an agent
/// there.
pub struct WorktreeChosen(pub WorktreeRef);

impl EventEmitter<WorktreeChosen> for ChatView {}

/// The shell uses the latest choice even after this chat leaves the screen.
pub struct WorktreeFormChanged(pub bool);

impl EventEmitter<WorktreeFormChanged> for ChatView {}

/// The form asks its host for a branch or pull request to start on, from
/// the picker filtered by `query`; [`ChatView::branch_picked`] takes it.
pub struct PickBranch {
    pub project: ProjectId,
    pub query: String,
}

impl EventEmitter<PickBranch> for ChatView {}

/// What a new chat is filled in with, such as to start on an issue or pull
/// request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefill {
    pub harness: Option<Harness>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: String,
    /// Starts in a new worktree, not where the session is.
    pub worktree: bool,
    /// The issue it is about, kept with a worktree made for it.
    pub issue: Option<Issue>,
    /// The pull request a new worktree checks out.
    pub pull: Option<Pull>,
    /// Sends the prompt at once.
    pub send: bool,
    /// Starts with the model and effort the user last picked, as a new chat
    /// does: an action configured for GitHub items starts with its own.
    pub last_picked: bool,
}

/// An issue to make a worktree for, whose branch is named after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub number: u64,
    pub title: String,
}

/// A pull request to check out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub url: String,
    pub number: u64,
    pub title: String,
}

/// What the chat keeps of where its blank session starts.
#[derive(Default)]
pub(super) struct Launch {
    new: Option<NewWorktree>,
    /// The issue the session was started on. It outlasts the form, which
    /// can close and open again.
    issue: Option<Issue>,
    /// A prompt to send once chasmd has taken the choices made for it.
    held: Option<Held>,
    /// The user went from the form to set the project's worktrees up.
    setting_up: bool,
}

/// A prompt that goes only on the model and effort chosen for it.
struct Held {
    prompt: String,
    /// Why chasmd refused any of them.
    refused: Vec<String>,
}

/// A one-shot answer from chasmd.
struct Remote<T> {
    req: Option<FetchId>,
    answer: Option<Result<T, String>>,
}

impl<T> Default for Remote<T> {
    fn default() -> Self {
        Self {
            req: None,
            answer: None,
        }
    }
}

/// The new-worktree form as [`crate::kept`] keeps it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KeptForm {
    branch: String,
    base: String,
    pull: Option<Chosen>,
    #[serde(default)]
    existing: Option<Existing>,
}

/// A branch that exists, checked out as it is.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Existing {
    /// As the create takes it: `search`, or `origin/search`.
    name: String,
    /// It is a remote's.
    remote: bool,
    /// Who wrote its latest commit and when, and its open pull request, as
    /// they were when it was picked.
    #[serde(default)]
    author: String,
    #[serde(default)]
    at_ms: Option<i64>,
    #[serde(default)]
    pull: Option<u64>,
}

impl Existing {
    fn local(name: String) -> Self {
        Self {
            name,
            remote: false,
            author: String::new(),
            at_ms: None,
            pull: None,
        }
    }

    fn of(b: &CheckoutBranch) -> Self {
        Self {
            name: b.name.clone(),
            remote: b.remote.is_some(),
            author: b.author.clone(),
            at_ms: b.at_ms,
            pull: None,
        }
    }

    /// What the worktree checks out: "checks out the remote branch · Ada,
    /// 25m ago".
    fn says(&self, now_ms: i64) -> String {
        let what = match self.remote {
            true => "checks out the remote branch",
            false => "checks out the local branch",
        };
        let ago = self.at_ms.map(|at| crate::shell::ago(at, now_ms));
        let last: Vec<String> = [Some(self.author.clone()).filter(|a| !a.is_empty()), ago]
            .into_iter()
            .flatten()
            .collect();
        match last.is_empty() {
            true => what.to_owned(),
            false => format!("{what} · {}", last.join(", ")),
        }
    }
}

/// A pull request the agent starts on, as the create asks for it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Chosen {
    /// What the create is given: a number, or the URL.
    arg: String,
    label: String,
    title: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Location,
    Base,
}

struct Picker {
    kind: Kind,
    selected: usize,
    scroll: ScrollHandle,
}

struct NewWorktree {
    branch: Entity<Editor>,
    base: Entity<Editor>,
    /// The menu's filter.
    filter: Entity<Editor>,
    picker: Option<Picker>,
    /// The pull request to start on, instead of a branch.
    pull: Option<Chosen>,
    /// The existing branch to check out, instead of making one.
    existing: Option<Existing>,
    /// The create on its way, and so the operation it runs as.
    op: Option<ActionId>,
    /// The create names its branch before its operation starts.
    naming: bool,
    /// Its naming was asked to stop: a stop's rejection says nothing.
    stopping: bool,
    error: Option<String>,
    branches: Remote<Vec<CheckoutBranch>>,
    /// What an empty base means, once chasmd said.
    default: Option<String>,
    missing: env_hint::Missing,
}

/// What a row of the menu does when picked.
#[derive(Clone)]
enum Pick {
    Worktree(WorktreeRef),
    NewWorktree,
    /// The picker of branches and pull requests, filtered by this.
    FromPicker(String),
    Existing(Existing),
    /// The base.
    Branch(String),
    Pull(Chosen),
    /// A branch name typed: the new worktree's.
    Named(String),
}

struct PickRow {
    pick: Option<Pick>,
    icon: Option<Icon>,
    mono: bool,
    label: String,
    detail: Option<String>,
    checked: bool,
}

impl PickRow {
    fn new(pick: Pick, icon: Icon, label: impl Into<String>) -> Self {
        Self {
            pick: Some(pick),
            icon: Some(icon),
            mono: false,
            label: label.into(),
            detail: None,
            checked: false,
        }
    }

    /// A heading or a note: not selectable.
    fn note(label: impl Into<String>) -> Self {
        Self {
            pick: None,
            icon: None,
            ..Self::new(Pick::NewWorktree, Icon::Plus, label)
        }
    }

    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

fn field_style() -> EditorStyle {
    EditorStyle {
        font_size: style::ty::CODE.design_size(),
        line_height: style::ty::CODE.design_line(),
        ..super::find::query_style()
    }
}

fn filter_style() -> EditorStyle {
    EditorStyle {
        font_size: style::ty::LABEL.design_size(),
        line_height: style::ty::LABEL.design_line(),
        ..super::find::query_style()
    }
}

/// A pull request typed: `#123`, or a GitHub pull request's URL.
fn typed_pull(text: &str) -> Option<Chosen> {
    let typed = crate::branch_picker::typed_pull(text)?;
    Some(Chosen {
        arg: text.trim().to_owned(),
        label: format!("#{}", typed.number),
        title: String::new(),
    })
}

/// What is wrong with the branch typed.
enum Problem {
    Invalid(String),
    HasWorktree(String, WorktreeRef),
    BranchOnly(String),
}

impl ChatView {
    /// Whether the creation request is spent, even if the session turned
    /// out to be ineligible. A missing place or a held prompt can change.
    pub fn open_worktree_form(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(facts) = &self.facts else {
            return false;
        };
        self.starts_worktree()
            || !facts.blank
            || facts.project.is_none()
            || matches!(facts.place, Some(Place::Home | Place::Folder))
            || self.toggle_new_worktree(cx)
    }

    /// Fills in the composer of a blank session with `prefill`, and sends
    /// it if it says so. Whether it is spent: it is too for a session that
    /// ran meanwhile, but not while the session's facts or draft haven't
    /// arrived or no action can go.
    pub fn prefill(&mut self, prefill: &Prefill, cx: &mut Context<Self>) -> bool {
        let Some(facts) = &self.facts else {
            return false;
        };
        if !facts.blank {
            return true;
        }
        // A draft made before chasmd's own arrives would conflict with it,
        // and nothing can be sent until every view is current.
        if self.mode != Mode::Active
            || self.live_ref(cx).is_none()
            || !self.hub.read(cx).state().can_act()
        {
            return false;
        }
        if prefill.worktree && !self.starts_worktree() && !self.toggle_new_worktree(cx) {
            return false;
        }
        self.launch.issue = prefill.issue.clone();
        if let (Some(new), Some(pull)) = (&mut self.launch.new, &prefill.pull) {
            new.pull = Some(Chosen {
                arg: pull.url.clone(),
                label: format!("#{}", pull.number),
                title: pull.title.clone(),
            });
            new.existing = None;
        }
        // The model first: it decides which efforts there are.
        if let Some(model) = &prefill.model {
            self.set_model(model, false, cx);
        }
        if let Some(effort) = &prefill.effort {
            self.choose_effort(effort.clone(), false, cx);
        }
        let session = self.session;
        self.actions
            .update(cx, |a, cx| a.edited(session, &prefill.prompt, cx));
        self.sync_editor(cx);
        // A new worktree's create carries the choices, and is refused with
        // them.
        let chosen = prefill.model.is_some() || prefill.effort.is_some();
        if prefill.send && chosen && !prefill.worktree {
            self.launch.held = Some(Held {
                prompt: prefill.prompt.clone(),
                refused: Vec::new(),
            });
        } else if prefill.send {
            self.send(SendMode::Queue, cx);
        }
        cx.notify();
        true
    }

    /// Lets go of a held prompt, as the user sends one.
    pub(super) fn release_held(&mut self) {
        self.launch.held = None;
    }

    /// Notes that chasmd refused a choice, for `why`, and returns all it
    /// has refused of those a held prompt waits on.
    pub(super) fn choice_refused(&mut self, why: String) -> String {
        let Some(held) = &mut self.launch.held else {
            return why;
        };
        held.refused.push(why);
        held.refused.join(". ")
    }

    /// Sends a held prompt once chasmd has `answered` every choice, unless
    /// it refused one or the composer no longer shows just that prompt: one
    /// recalled over it or a file attached is the user's to send.
    pub(super) fn send_held(&mut self, answered: bool, cx: &mut Context<Self>) {
        if !answered {
            return;
        }
        if let Some(held) = self.launch.held.take()
            && held.refused.is_empty()
            && self.draft_text(cx) == held.prompt
            && self.editor.read(cx).text() == held.prompt
            && self.draft_attachments(cx).is_empty()
        {
            self.send(SendMode::Queue, cx);
        }
    }

    /// Turns starting in a new worktree on or off. `false` when the
    /// session isn't a blank one in a git project, where the host opens a
    /// blank session first.
    pub fn toggle_new_worktree(&mut self, cx: &mut Context<Self>) -> bool {
        let git = self.blank_facts(cx).is_some_and(|f| {
            f.project.is_some() && matches!(f.place, Some(Place::Main | Place::Worktree))
        });
        if !git || self.mode != Mode::Active {
            return false;
        }
        match &self.launch.new {
            // It is on its way.
            Some(new) if new.op.is_some() => {}
            Some(_) => self.dismiss_worktree_form(cx),
            None => {
                let field = |style: fn() -> EditorStyle, cx: &mut Context<Self>| {
                    cx.new(|cx| chasm_ui::theme::editor("", move |_| style(), cx))
                };
                let (branch, base, filter) = (
                    field(field_style, cx),
                    field(field_style, cx),
                    field(filter_style, cx),
                );
                for editor in [&branch, &base] {
                    // Each one's placeholder shows while it is empty.
                    cx.observe(editor, |_, _, cx| cx.notify()).detach();
                    // Only a change of the text makes what was said about it stale.
                    cx.subscribe(editor, |this, _, event, _| {
                        if matches!(event, EditorEvent::Edited)
                            && let Some(new) = &mut this.launch.new
                        {
                            new.error = None;
                        }
                    })
                    .detach();
                }
                cx.observe(&filter, |_, _, cx| cx.notify()).detach();
                cx.subscribe(&filter, |this, _, event, cx| {
                    if matches!(event, EditorEvent::Edited)
                        && let Some(picker) =
                            this.launch.new.as_mut().and_then(|n| n.picker.as_mut())
                    {
                        picker.selected = 0;
                        picker.scroll.scroll_to_item(0);
                        cx.notify();
                    }
                })
                .detach();
                self.launch.new = Some(NewWorktree {
                    branch,
                    base,
                    filter,
                    picker: None,
                    pull: None,
                    existing: None,
                    op: None,
                    naming: false,
                    stopping: false,
                    error: None,
                    branches: Remote::default(),
                    default: None,
                    missing: env_hint::Missing::default(),
                });
                cx.emit(WorktreeFormChanged(true));
                self.ask_branches(cx);
                self.ask_missing_env(cx);
            }
        }
        cx.notify();
        true
    }

    /// Whether the branch or base field, or the menu's filter, has focus:
    /// a press in the pane leaves it there.
    pub fn launch_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.launch.new.as_ref().is_some_and(|n| {
            [&n.branch, &n.base, &n.filter]
                .iter()
                .any(|e| e.read(cx).focus_handle(cx).contains_focused(window, cx))
        })
    }

    /// Whether the composer's send starts a new worktree.
    pub(crate) fn starts_worktree(&self) -> bool {
        self.launch.new.is_some()
    }

    pub(super) fn kept_worktree_form(&self, cx: &App) -> Option<KeptForm> {
        let Some(new) = &self.launch.new else {
            return self.kept_form.clone();
        };
        Some(KeptForm {
            branch: new.branch.read(cx).text().to_owned(),
            base: new.base.read(cx).text().to_owned(),
            pull: new.pull.clone(),
            existing: new.existing.clone(),
        })
    }

    /// Opens the form an earlier process kept, once it can open.
    pub(super) fn restore_worktree_form(&mut self, cx: &mut Context<Self>) {
        if self.kept_form.is_none() || !self.open_worktree_form(cx) {
            return;
        }
        if let (Some(kept), Some(new)) = (self.kept_form.take(), &mut self.launch.new) {
            new.pull = kept.pull;
            new.existing = kept.existing;
            for (editor, text) in [(&new.branch, &kept.branch), (&new.base, &kept.base)] {
                editor.update(cx, |e, cx| e.set_text(text, cx));
            }
        }
    }

    fn dismiss_worktree_form(&mut self, cx: &mut Context<Self>) {
        self.launch.new = None;
        cx.emit(WorktreeFormChanged(false));
    }

    /// Whether the send's create is on its way: the draft, the agent and
    /// its settings went with it, so none of them can change until it
    /// hands over or comes back.
    pub(super) fn launching(&self) -> bool {
        self.launch.new.as_ref().is_some_and(|n| n.op.is_some())
    }

    /// Sets the create on its way, or back, and the prompt's lock with it.
    fn set_launch_op(&mut self, op: Option<ActionId>, cx: &mut Context<Self>) {
        if let Some(new) = &mut self.launch.new {
            new.op = op;
            if op.is_none() {
                new.naming = false;
                new.stopping = false;
            }
        }
        let locked = self.mode != Mode::Active || self.launching();
        self.editor
            .update(cx, |editor, cx| editor.set_read_only(locked, cx));
    }

    fn launch_done(&mut self, _: &LaunchDone, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_composer(window, cx);
    }

    fn project_id(&self) -> Option<ProjectId> {
        self.facts.as_ref()?.project.clone()
    }

    fn ask_branches(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project_id() else {
            return;
        };
        let me = cx.weak_entity();
        let id = self.hub.update(cx, |hub, _| {
            let what = FetchReq::CheckoutBranches {
                project,
                ask_remotes: false,
            };
            hub.fetch_to(what, me, Self::launch_fetched)
        });
        if let Some(new) = &mut self.launch.new {
            new.branches = Remote {
                req: Some(id),
                answer: None,
            };
        }
    }

    fn launch_fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Some(new) = &mut self.launch.new else {
            return;
        };
        let why = |e: &FetchError| match e {
            FetchError::Internal { message } => message.clone(),
            other => format!("{other:?}"),
        };
        if Some(fetched.req) == new.branches.req {
            if let Ok(FetchBody::CheckoutBranches { base, .. }) = &fetched.body {
                new.default = base.clone();
            }
            new.branches = Remote {
                req: None,
                answer: Some(match &fetched.body {
                    Ok(FetchBody::CheckoutBranches { branches, .. }) => Ok(branches.clone()),
                    Ok(other) => Err(format!("unexpected answer {other:?}")),
                    Err(e) => Err(why(e)),
                }),
            };
        }
        cx.notify();
    }

    // ---- the menu ----

    /// Opens the menu of `kind`, or closes it if it shows that one.
    /// The key shared by the controls that open the picker, which a press
    /// on one of them closes it by.
    fn picker_owner(&self, cx: &Context<Self>) -> (gpui::EntityId, &'static str) {
        (cx.entity_id(), "launch-picker")
    }

    /// Closes the menu, whichever is open.
    pub(super) fn close_launch_picker(&mut self) {
        if let Some(new) = &mut self.launch.new {
            new.picker = None;
        }
    }

    fn open_picker(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = &mut self.launch.new else {
            return;
        };
        if new.op.is_some() {
            return;
        }
        if new.picker.as_ref().is_some_and(|p| p.kind == kind) {
            return self.close_picker(window, cx);
        }
        // One menu is open at a time.
        self.model_menu = false;
        self.agent_menu = false;
        self.setting_menu = None;
        let Some(new) = &mut self.launch.new else {
            return;
        };
        new.picker = Some(Picker {
            kind,
            selected: 0,
            scroll: ScrollHandle::new(),
        });
        new.filter.update(cx, |f, cx| f.set_text("", cx));
        let handle = new.filter.read(cx).focus_handle(cx);
        // The menu's typed names and the base's list depend on them.
        let stale = matches!(new.branches.answer, Some(Err(_)));
        window.focus(&handle, cx);
        if stale {
            self.ask_branches(cx);
        }
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(new) = &mut self.launch.new {
            new.picker = None;
        }
        self.focus_composer(window, cx);
        cx.notify();
    }

    pub(super) fn open_location_menu(
        &mut self,
        _: &OpenLocationMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Without the fields on, the menu turns them on to have a place.
        if self.launch.new.is_none() && !self.toggle_new_worktree(cx) {
            return;
        }
        self.open_picker(Kind::Location, window, cx);
    }

    pub(super) fn open_base_menu(
        &mut self,
        _: &OpenBaseMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .launch
            .new
            .as_ref()
            .is_some_and(|n| n.pull.is_none() && n.existing.is_none())
        {
            self.open_picker(Kind::Base, window, cx);
        }
    }

    fn picker_move(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self
            .picker_rows(cx)
            .iter()
            .filter(|r| r.pick.is_some())
            .count();
        if let Some(picker) = self.launch.new.as_mut().and_then(|n| n.picker.as_mut())
            && n > 0
        {
            picker.selected = (picker.selected as isize + by).rem_euclid(n as isize) as usize;
            picker.scroll.scroll_to_item(picker.selected);
            cx.notify();
        }
    }

    fn picker_pick(&mut self, _: &PickerPick, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self
            .launch
            .new
            .as_ref()
            .and_then(|n| n.picker.as_ref())
            .map(|p| p.selected)
        else {
            return;
        };
        let pick = self
            .picker_rows(cx)
            .into_iter()
            .filter_map(|r| r.pick)
            .nth(selected);
        if let Some(pick) = pick {
            self.launch_pick(pick, window, cx);
        }
    }

    fn launch_pick(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let default = self.default_branch();
        let Some(new) = &mut self.launch.new else {
            return;
        };
        match pick {
            Pick::Worktree(at) => {
                self.dismiss_worktree_form(cx);
                cx.emit(WorktreeChosen(at));
                self.focus_composer(window, cx);
            }
            Pick::NewWorktree => {
                new.pull = None;
                new.existing = None;
                self.close_picker(window, cx);
            }
            Pick::FromPicker(query) => {
                self.close_picker(window, cx);
                self.ask_for_branch(query, cx);
            }
            Pick::Existing(branch) => {
                new.pull = None;
                new.existing = Some(branch);
                new.error = None;
                for editor in [&new.branch, &new.base] {
                    editor.update(cx, |e, cx| e.set_text("", cx));
                }
                self.close_picker(window, cx);
            }
            Pick::Branch(branch) => {
                // The default branch is what an empty field means.
                let text = if default.as_deref() == Some(branch.as_str()) {
                    String::new()
                } else {
                    branch
                };
                new.base.update(cx, |e, cx| e.set_text(&text, cx));
                self.close_picker(window, cx);
            }
            Pick::Pull(chosen) => {
                new.pull = Some(chosen);
                new.existing = None;
                new.branch.update(cx, |e, cx| e.set_text("", cx));
                self.close_picker(window, cx);
            }
            Pick::Named(name) => {
                new.pull = None;
                new.existing = None;
                new.branch.update(cx, |e, cx| e.set_text(&name, cx));
                self.close_picker(window, cx);
            }
        }
        cx.notify();
    }

    /// The branch an empty base means; until chasmd says, the one the
    /// project's main checkout is on.
    fn default_branch(&self) -> Option<String> {
        if let Some(base) = self.launch.new.as_ref().and_then(|n| n.default.clone()) {
            return Some(base);
        }
        self.facts
            .as_ref()?
            .worktrees
            .iter()
            .find(|w| w.main)
            .and_then(|w| w.branch.clone())
    }

    /// The branches to start from: chasmd's list once it came, the default
    /// first, else those the worktrees are on.
    fn base_branches(&self, new: &NewWorktree) -> Vec<String> {
        let Some(Ok(all)) = &new.branches.answer else {
            return self
                .facts
                .as_ref()
                .map(|f| {
                    f.worktrees
                        .iter()
                        .filter_map(|w| w.branch.clone())
                        .collect()
                })
                .unwrap_or_default();
        };
        let mut all: Vec<String> = (all.iter())
            .filter(|b| b.remote.is_none())
            .map(|b| b.name.clone())
            .collect();
        all.sort();
        let at = self
            .default_branch()
            .and_then(|d| all.iter().position(|b| *b == d));
        if let Some(at) = at {
            let default = all.remove(at);
            all.insert(0, default);
        }
        all
    }

    /// A branch's row: its checkout, or the worktree that has it.
    fn branch_row(&self, b: &CheckoutBranch) -> PickRow {
        let worktree = (self.facts.iter())
            .flat_map(|f| &f.worktrees)
            .find(|w| b.remote.is_none() && w.branch.as_deref() == Some(b.name.as_str()));
        if let Some(w) = worktree {
            return PickRow::new(Pick::Worktree(w.at.clone()), Icon::Branch, &b.name)
                .mono()
                .detail(if w.main {
                    "main checkout · opens it"
                } else {
                    "has a worktree · opens it"
                });
        }
        let detail = match b.at_ms {
            None => "not fetched yet".to_owned(),
            Some(at) => {
                let ago = crate::shell::ago(at, crate::sidebar::now_ms());
                match (&b.remote, b.author.as_str()) {
                    (None, _) => format!("{ago} · local"),
                    (_, "") => ago,
                    (_, author) => format!("{ago} · {author}"),
                }
            }
        };
        PickRow::new(Pick::Existing(Existing::of(b)), Icon::Branch, &b.name)
            .mono()
            .detail(detail)
    }

    fn picker_rows(&self, cx: &App) -> Vec<PickRow> {
        let (Some(new), Some(facts)) = (&self.launch.new, &self.facts) else {
            return Vec::new();
        };
        let Some(picker) = &new.picker else {
            return Vec::new();
        };
        let query = new.filter.read(cx).text().trim().to_owned();
        let bare = query.trim_start_matches('#').to_owned();
        let fit = |text: &str| query.is_empty() || chasm_core::fuzzy::score(&bare, text).is_some();
        let mut rows = Vec::new();
        match picker.kind {
            Kind::Location => {
                let shown = |w: &ProjectWorktree| {
                    let name = w.branch.clone().unwrap_or_else(|| "detached".into());
                    let row = PickRow::new(Pick::Worktree(w.at.clone()), Icon::Branch, name).mono();
                    match (w.main, w.pr) {
                        (true, _) => row.detail("main checkout"),
                        (_, Some(n)) => row.detail(format!("#{n}")),
                        _ => row,
                    }
                };
                if query.is_empty() {
                    if let Some(main) = facts.worktrees.iter().find(|w| w.main) {
                        rows.push(shown(main));
                    }
                    rows.push(
                        PickRow::new(Pick::NewWorktree, Icon::Plus, "New worktree")
                            .detail("named from your prompt"),
                    );
                    rows.push(
                        PickRow::new(Pick::FromPicker(String::new()), Icon::Branch, FROM_PICKER)
                            .detail("one that exists, forks too"),
                    );
                    let others: Vec<_> = facts.worktrees.iter().filter(|w| !w.main).collect();
                    if !others.is_empty() {
                        rows.push(PickRow::note("Worktrees"));
                        rows.extend(others.into_iter().map(shown));
                    }
                } else {
                    let hits: Vec<_> = facts
                        .worktrees
                        .iter()
                        .filter(|w| w.branch.as_deref().is_some_and(&fit))
                        .collect();
                    let exact = hits
                        .iter()
                        .any(|w| w.branch.as_deref() == Some(query.as_str()));
                    // A bare number is a pull request here, as `#N` is.
                    let typed = typed_pull(&query).or_else(|| {
                        query
                            .parse::<u64>()
                            .ok()
                            .and_then(|n| typed_pull(&format!("#{n}")))
                    });
                    if let Some(chosen) = typed.clone() {
                        let label = format!("Pull request {}", chosen.label);
                        rows.push(PickRow::new(Pick::Pull(chosen), Icon::Pr, label));
                    }
                    rows.extend(hits.into_iter().map(shown));
                    // Only those with the text itself in them: a new name
                    // typed in full would match others loosely.
                    let lower = query.to_lowercase();
                    let known = new.branches.answer.iter().flatten().flatten();
                    let found: Vec<_> = known
                        .filter(|b| b.name.to_lowercase().contains(&lower))
                        .map(|b| self.branch_row(b))
                        .filter(|row| matches!(row.pick, Some(Pick::Existing(_))))
                        .take(BRANCHES_FOUND)
                        .collect();
                    let exact = exact || found.iter().any(|row| row.label == query);
                    rows.extend(found);
                    if !exact && typed.is_none() && !invalid_name(&query) {
                        rows.push(
                            PickRow::new(Pick::Named(query.clone()), Icon::Plus, "New worktree")
                                .detail(query.clone()),
                        );
                    }
                    let find = match &typed {
                        _ if names_from_picker(&query) => String::new(),
                        Some(chosen) if !query.contains('/') => chosen.label.clone(),
                        _ => query.clone(),
                    };
                    rows.push(
                        PickRow::new(Pick::FromPicker(find), Icon::Branch, FROM_PICKER)
                            .detail("look on the remotes too"),
                    );
                }
            }
            Kind::Base => {
                let now = new.base.read(cx).text().trim().to_owned();
                let default = self.default_branch();
                let all = self.base_branches(new);
                let matches: Vec<_> = all.iter().filter(|b| fit(b)).collect();
                if matches.is_empty() {
                    rows.push(PickRow::note(match &new.branches.answer {
                        None => "Loading branches…".to_owned(),
                        Some(Err(e)) => e.clone(),
                        Some(Ok(_)) => "No branch matches".to_owned(),
                    }));
                }
                for b in matches {
                    let mut row =
                        PickRow::new(Pick::Branch(b.clone()), Icon::Branch, b.clone()).mono();
                    row.checked = *b == now || (now.is_empty() && Some(b) == default.as_ref());
                    rows.push(row);
                }
            }
        }
        rows
    }

    fn picker_panel(&self, new: &NewWorktree, picker: &Picker, cx: &Context<Self>) -> AnyElement {
        let mut at = 0;
        let list: Vec<_> = self
            .picker_rows(cx)
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                let d = div()
                    .id(("launch-row", i))
                    .flex_none()
                    .h(style::r(ROW_HEIGHT))
                    .px(style::space::S8)
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .rounded(style::radius::R5)
                    .ty(style::ty::LABEL);
                let Some(pick) = row.pick.clone() else {
                    return d
                        .text_color(style::faint())
                        .children(row.icon.map(|i| {
                            icon(i, style::icon::I12)
                                .flex_none()
                                .text_color(style::faint())
                        }))
                        .child(div().flex_none().child(SharedString::from(row.label)))
                        .child(div().flex_1())
                        .children(row.detail.map(|t| {
                            div()
                                .min_w_0()
                                .truncate()
                                .ty(style::ty::CAPTION)
                                .child(SharedString::from(t))
                        }))
                        .into_any_element();
                };
                let selected = at == picker.selected;
                at += 1;
                d.cursor_pointer()
                    .text_color(style::text())
                    .when(selected, |d| d.bg(style::sel()))
                    .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.launch_pick(pick.clone(), window, cx);
                        }),
                    )
                    .children(row.icon.map(|i| {
                        icon(i, style::icon::I12)
                            .flex_none()
                            .text_color(style::muted())
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(row.mono, |d| d.ty(style::ty::CODE))
                            .child(SharedString::from(row.label)),
                    )
                    .child(div().flex_1())
                    .children(row.detail.map(|t| {
                        div()
                            .flex_none()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(SharedString::from(t))
                    }))
                    .when(row.checked, |d| {
                        d.child(icon(Icon::Check, style::icon::I12).text_color(style::muted()))
                    })
                    .into_any_element()
            })
            .collect();
        let (title, placeholder) = match picker.kind {
            Kind::Location => (
                None,
                "Find a worktree, or type a branch name, #123 or a PR link",
            ),
            Kind::Base => (Some("Start from".to_owned()), "Filter branches"),
        };
        let empty = new.filter.read(cx).text().is_empty();
        let panel = div()
            .id("launch-picker")
            .w(style::r(440.))
            .flex()
            .flex_col()
            .rounded(style::radius::R7)
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .shadow(crate::style::modal_shadow())
            .floats()
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|this, press, window, cx| {
                // A press on the control that opened the menu closes it, and
                // the click it begins must not open it again.
                chasm_ui::menu::note_press_closed(&this.picker_owner(cx), press, cx);
                this.close_picker(window, cx)
            }))
            .children(title.map(|t| {
                div()
                    .px(style::space::S14)
                    .pt(style::space::S8)
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(t)
            }))
            .child(
                div()
                    .key_context(PICKER)
                    .on_action(cx.listener(|this, _: &PickerNext, _, cx| this.picker_move(1, cx)))
                    .on_action(
                        cx.listener(|this, _: &PickerPrevious, _, cx| this.picker_move(-1, cx)),
                    )
                    .on_action(cx.listener(Self::picker_pick))
                    .on_action(cx.listener(|this, _: &PickerClose, window, cx| {
                        this.close_picker(window, cx)
                    }))
                    .m(style::space::S8)
                    .h(style::r(30.))
                    .px(style::space::S8)
                    .relative()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::accent())
                    .bg(style::bg())
                    .child(icon(Icon::Search, style::icon::I12).text_color(style::faint()))
                    .child(div().flex_1().min_w_0().child(new.filter.clone()))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(style::r(30.))
                                .ty(style::ty::LABEL)
                                .text_color(style::faint())
                                .child(placeholder),
                        )
                    }),
            )
            .child(
                div()
                    .id("launch-list")
                    .flex()
                    .flex_col()
                    .px(style::space::S8)
                    .pb(style::space::S8)
                    .max_h(style::r(ROWS * ROW_HEIGHT + 8.))
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll)
                    .children(list)
                    .child(chasm_ui::scroll_edges::scroll_edges(
                        "chat-launch-edges",
                        &picker.scroll,
                    )),
            )
            .child({
                let hint = |keys: &[&'static str], what: &'static str| {
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S4)
                        .children(
                            keys.iter()
                                .map(|k| super::ui::kbd(*k, super::ui::Cap::Outline)),
                        )
                        .child(what)
                };
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S10)
                    .px(style::space::S14)
                    .py(style::space::S6)
                    .border_t_1()
                    .border_color(style::border())
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(hint(&["↑", "↓"], "choose"))
                    .child(hint(&["↵"], "use"))
                    .child(div().flex_1())
                    .child(hint(&["esc"], "close"))
            });
        deferred(
            anchored()
                .anchor(gpui::Anchor::BottomRight)
                .offset(gpui::point(
                    px(0.),
                    -style::r(8.).to_pixels(chasm_ui::theme::rem(cx)),
                ))
                .snap_to_window_with_margin(chasm_ui::menu::WINDOW_MARGIN)
                .child(panel),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// Asks the host for a branch or pull request from the picker.
    fn ask_for_branch(&mut self, query: String, cx: &mut Context<Self>) {
        if self.launching() {
            return;
        }
        if let Some(project) = self.project_id() {
            cx.emit(PickBranch { project, query });
        }
    }

    /// Fills the form in with what was picked. What has a worktree starts
    /// an agent there instead.
    pub fn branch_picked(&mut self, what: &Picked, cx: &mut Context<Self>) {
        let Some(new) = self.launch.new.as_mut().filter(|n| n.op.is_none()) else {
            return;
        };
        let mut named = String::new();
        (new.pull, new.existing) = (None, None);
        match what {
            Picked::Worktree(at) => {
                self.dismiss_worktree_form(cx);
                cx.emit(WorktreeChosen(at.clone()));
                return cx.notify();
            }
            Picked::Branch(b) => {
                new.existing = Some(Existing {
                    name: b.name.clone(),
                    remote: b.remote.is_some(),
                    author: b.author.clone(),
                    at_ms: b.at_ms,
                    pull: b.pull,
                });
            }
            Picked::Pull(p) => {
                new.pull = Some(Chosen {
                    arg: p.url.clone(),
                    label: format!("#{}", p.number),
                    title: p.title.clone(),
                });
            }
            Picked::New(name) => named = name.clone(),
        }
        new.error = None;
        new.branch.update(cx, |e, cx| e.set_text(&named, cx));
        cx.notify();
    }

    /// Whether the form says what to check out, so that it can start
    /// without a prompt.
    pub(super) fn starts_without_prompt(&self, cx: &App) -> bool {
        self.launch.new.as_ref().is_some_and(|new| {
            new.pull.is_some()
                || new.existing.is_some()
                || Self::types_remote_branch(new, cx)
                || typed_pull(new.branch.read(cx).text()).is_some()
        })
    }

    fn change_branch(&self, can_act: bool, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        text_button("launch-change-branch", "Change", can_act).when(can_act, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.ask_for_branch(String::new(), cx)))
        })
    }

    // ---- send ----

    /// What is wrong with the branch typed.
    fn problem(&self, cx: &App) -> Option<Problem> {
        let new = self.launch.new.as_ref()?;
        if new.pull.is_some() || new.existing.is_some() {
            return None;
        }
        let name = new.branch.read(cx).text().trim().to_owned();
        if name.is_empty() || typed_pull(&name).is_some() {
            return None;
        }
        if invalid_name(&name) {
            return Some(Problem::Invalid(name));
        }
        let facts = self.facts.as_ref()?;
        if let Some(w) = facts
            .worktrees
            .iter()
            .find(|w| w.branch.as_deref() == Some(name.as_str()))
        {
            return Some(Problem::HasWorktree(name, w.at.clone()));
        }
        match &new.branches.answer {
            Some(Ok(all)) if all.iter().any(|b| b.remote.is_none() && b.name == name) => {
                Some(Problem::BranchOnly(name))
            }
            _ => None,
        }
    }

    /// Whether the name typed is a remote's branch, checked out as it is.
    fn types_remote_branch(new: &NewWorktree, cx: &App) -> bool {
        let name = new.branch.read(cx).text().trim();
        (new.branches.answer.iter().flatten().flatten())
            .any(|b| b.remote.is_some() && b.name == name)
    }

    /// Creates the worktree with the draft as its agent's first prompt.
    /// Whether it did: not while one is being made, nor on a name chasmd
    /// would refuse.
    pub(super) fn start_worktree(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(new) = &self.launch.new else {
            return false;
        };
        let (Some(facts), true) = (&self.facts, new.op.is_none()) else {
            return true;
        };
        let (Some(project), harness) = (facts.project.clone(), facts.harness) else {
            return true;
        };
        let typed = new.branch.read(cx).text().trim().to_owned();
        let pull = new
            .pull
            .as_ref()
            .map(|c| c.arg.clone())
            .or_else(|| typed_pull(&typed).map(|c| c.arg));
        let as_is = new.existing.is_some() || Self::types_remote_branch(new, cx);
        let name = match &new.existing {
            _ if pull.is_some() => String::new(),
            Some(branch) => branch.name.clone(),
            None => typed,
        };
        // What exists has no base; the field for it doesn't show.
        let base = match as_is {
            true => String::new(),
            false => new.base.read(cx).text().trim().to_owned(),
        };
        let prompt = self.draft_text(cx).trim().to_owned();
        let attachments = self
            .actions
            .read(cx)
            .draft(self.session)
            .map(|d| d.attachments().to_vec())
            .unwrap_or_default();
        // The problem under the head says what, when there is one.
        let chosen = as_is || pull.is_some();
        let error = if prompt.is_empty() && attachments.is_empty() && !chosen {
            Some("Write a prompt to start with.")
        } else if self.problem(cx).is_some() {
            Some("")
        } else if !base.is_empty() && invalid_name(&base) {
            Some("That isn't a branch name git takes for a base.")
        } else if !self.hub.read(cx).state().can_act() {
            Some("chasmd isn't connected.")
        } else {
            None
        };
        if let Some(error) = error {
            if let Some(new) = &mut self.launch.new {
                new.error = (!error.is_empty()).then(|| error.to_owned());
            }
            cx.notify();
            return true;
        }
        let onto_pull = pull.is_some();
        let issue = self.launch.issue.clone().filter(|_| !onto_pull);
        let naming = name.is_empty() && !onto_pull && !prompt.is_empty() && issue.is_none();
        let action = Action::CreateWorktree {
            start: None,
            project,
            name,
            base: (!onto_pull && !base.is_empty()).then_some(base),
            pr: pull,
            prompt: (!prompt.is_empty()).then_some(prompt),
            attachments,
            agent: true,
            harness,
            from: None,
            // The blank session's own choices carry over.
            model: facts.model.clone(),
            effort: facts.effort.clone(),
            issue: issue.as_ref().map(|i| i.number),
            issue_title: issue.map(|i| i.title),
            last_picked: false,
        };
        let id = self
            .actions
            .update(cx, |a, cx| a.launch_worktree(self.session, action, cx));
        self.set_launch_op(Some(id), cx);
        if let Some(new) = &mut self.launch.new {
            new.naming = naming;
            new.stopping = false;
            new.error = None;
        }
        cx.notify();
        true
    }

    /// Stops the create naming its branch; its draft stays.
    fn stop_naming(&mut self, cx: &mut Context<Self>) {
        let Some(new) = &mut self.launch.new else {
            return;
        };
        let (Some(op), false) = (new.op, new.stopping) else {
            return;
        };
        new.stopping = true;
        self.hub.update(cx, |hub, _| {
            hub.act(Action::StopWorktreeOp { op, attempt: op })
        });
        cx.notify();
    }

    pub(super) fn launch_finished(
        &mut self,
        finished: &worktree::Finished,
        cx: &mut Context<Self>,
    ) {
        let Some(new) = self
            .launch
            .new
            .as_ref()
            .filter(|n| n.op == Some(finished.id))
        else {
            return;
        };
        let stopping = new.stopping;
        self.set_launch_op(None, cx);
        match &finished.outcome {
            Outcome::Started(session) => {
                self.dismiss_worktree_form(cx);
                cx.emit(WorktreeStarted(*session));
            }
            Outcome::Existing(path) => {
                self.dismiss_worktree_form(cx);
                if let Some(project) = self.project_id() {
                    cx.emit(WorktreeChosen(WorktreeRef {
                        project,
                        path: path.clone(),
                    }));
                }
            }
            Outcome::Failed { message, stopped } => {
                if !(stopping && *stopped)
                    && let Some(new) = &mut self.launch.new
                {
                    new.error = Some(message.clone());
                }
            }
        }
        cx.notify();
    }

    /// The composer head's place for a new worktree: the project, the
    /// branch and what it starts from, a pull request, or the step the
    /// create is at.
    pub(super) fn new_worktree_location(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let new = self.launch.new.as_ref()?;
        let facts = self.facts.as_ref()?;
        let project = facts.project_name.clone().unwrap_or_default();
        let can_act = self.hub.read(cx).state().can_act();
        let busy = new.op.is_some();
        let prefix = div()
            .id("launch-location")
            .flex_none()
            .h(style::r(22.))
            .px(style::space::S6)
            .flex()
            .items_center()
            .gap(style::space::S6)
            .rounded(style::radius::R5)
            .text_color(style::text())
            .when(!busy, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(style::hover()))
                    .tooltip_beside(|_, cx| {
                        crate::tooltip::keyed(
                            "Where the agent runs: a new worktree, or one that exists.",
                            Some(chasm_editor::by_platform!("⌥L", "Alt+L")),
                            cx,
                        )
                    })
                    .on_menu_click(
                        self.picker_owner(cx),
                        cx.listener(|this, _, window, cx| {
                            this.open_picker(Kind::Location, window, cx)
                        }),
                    )
            })
            .child(
                icon(
                    if new.pull.is_some() {
                        Icon::Pr
                    } else if new.existing.is_some() {
                        Icon::Branch
                    } else {
                        Icon::Plus
                    },
                    style::icon::I12,
                )
                .flex_none()
                .text_color(style::accent()),
            )
            .child(project)
            .child(div().text_color(style::faint()).child("›"));
        let row = new
            .op
            .and_then(|op| worktree::operation(self.hub.read(cx), &self.index.lease, op));
        let body = if new.op.is_some() && row.is_none() && new.naming {
            let label = if new.stopping {
                "Stopping…"
            } else {
                "Naming the worktree…"
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(div().min_w_0().truncate().child(super::ui::shimmer(label)))
                .child(div().flex_1())
                .child(
                    text_button("launch-stop-naming", "Cancel", !new.stopping)
                        .when(!new.stopping, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| this.stop_naming(cx)))
                        }),
                )
                .into_any_element()
        } else if new.op.is_some() {
            let branch = row.as_ref().and_then(|r| r.branch.clone());
            let step = row.map_or_else(
                || "Creating the worktree…".to_owned(),
                |row| match row.steps.get(row.step as usize) {
                    Some(label) => {
                        format!("{label} · step {} of {}", row.step + 1, row.steps.len())
                    }
                    None => "Starting the agent…".to_owned(),
                },
            );
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .children(branch.map(|branch| {
                    div()
                        .flex_none()
                        .max_w(style::r(200.))
                        .truncate()
                        .ty(style::ty::CODE)
                        .text_color(style::text())
                        .child(SharedString::from(branch))
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(style::muted())
                        .child(SharedString::from(step)),
                )
                .into_any_element()
        } else if let Some(chosen) = &new.pull {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(
                    div()
                        .flex_none()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(style::accent())
                        .child(SharedString::from(chosen.label.clone())),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(style::text())
                        .child(SharedString::from(chosen.title.clone())),
                )
                .child(div().flex_1())
                .child(self.change_branch(can_act, cx))
                .into_any_element()
        } else if let Some(branch) = &new.existing {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .ty(style::ty::CODE)
                        .text_color(style::accent())
                        .child(SharedString::from(branch.name.clone())),
                )
                .children(branch.pull.map(|n| {
                    div()
                        .flex_none()
                        .text_color(style::run())
                        .child(SharedString::from(format!("#{n}")))
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(style::faint())
                        .child(SharedString::from(branch.says(crate::sidebar::now_ms()))),
                )
                .child(div().flex_1())
                .child(self.change_branch(can_act, cx))
                .into_any_element()
        } else {
            let typed = typed_pull(new.branch.read(cx).text());
            let field = |editor: &Entity<Editor>,
                         width: f32,
                         placeholder: SharedString,
                         tip: &'static str,
                         key: Option<&'static str>,
                         bad| {
                let empty = editor.read(cx).text().is_empty();
                let handle = editor.read(cx).focus_handle(cx);
                let owner = editor.clone();
                div()
                    .id(("launch-field", editor.entity_id().as_u64() as usize))
                    .relative()
                    .cursor_text()
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        // The composer around the head takes the focus on a
                        // click, unless it is told this one is handled.
                        cx.stop_propagation();
                        window.prevent_default();
                        window.focus(&handle, cx);
                        // A cached editor paints again, and takes the typed
                        // text, only once it is told its focus changed.
                        owner.update(cx, |_, cx| cx.notify());
                    })
                    .flex_1()
                    .min_w(style::r(48.))
                    .max_w(style::r(width))
                    .h(style::r(24.))
                    .px(style::space::S8)
                    .flex()
                    .items_center()
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(if bad { style::wait() } else { style::border() })
                    .bg(style::bg())
                    .hover(|s| s.border_color(style::edge()))
                    .tooltip_beside(move |_, cx| crate::tooltip::keyed(tip, key, cx))
                    .child(div().flex_1().min_w_0().child(editor.clone()))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(style::space::S8)
                                .ty(style::ty::CODE)
                                .text_color(style::faint())
                                .child(placeholder),
                        )
                    })
            };
            let default = self.default_branch().unwrap_or_else(|| "main".into());
            let bad = self.problem(cx).is_some();
            let (placeholder, tip) = match &self.launch.issue {
                Some(issue) => (
                    format!("named after #{}", issue.number),
                    "The new branch's name. Left empty, it is named after the issue.",
                ),
                None => (
                    "named on send".to_owned(),
                    "The new branch's name. Left empty, a model names it from your prompt when you send.",
                ),
            };
            let row = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .key_context(CONTEXT)
                .on_action(cx.listener(Self::launch_done))
                .child(field(&new.branch, 200., placeholder.into(), tip, None, bad));
            if let Some(chosen) = typed {
                row.child(
                    div()
                        .flex_none()
                        .text_color(style::faint())
                        .child(SharedString::from(format!(
                            "starts on pull request {}",
                            chosen.label
                        ))),
                )
            } else if Self::types_remote_branch(new, cx) {
                row.child(
                    div()
                        .flex_none()
                        .text_color(style::faint())
                        .child("checks out the remote branch"),
                )
            } else {
                row.child(div().flex_none().text_color(style::faint()).child("from"))
                    .child(field(
                        &new.base,
                        96.,
                        default.into(),
                        "The branch the new worktree starts from.",
                        None,
                        {
                            let text = new.base.read(cx).text().trim().to_owned();
                            !text.is_empty() && invalid_name(&text)
                        },
                    ))
                    .child(
                        div()
                            .id("launch-base-chevron")
                            .flex_none()
                            .size(style::r(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(style::radius::R5)
                            .cursor_pointer()
                            .hover(|s| s.bg(style::hover()))
                            .tooltip_beside(|_, cx| {
                                crate::tooltip::keyed(
                                    "Choose the starting branch",
                                    Some(chasm_editor::by_platform!("⌥B", "Alt+B")),
                                    cx,
                                )
                            })
                            .child(
                                icon(Icon::ChevronDown, style::icon::I10)
                                    .text_color(style::muted()),
                            )
                            .on_menu_click(
                                self.picker_owner(cx),
                                cx.listener(|this, _, window, cx| {
                                    this.open_picker(Kind::Base, window, cx)
                                }),
                            ),
                    )
            }
            .into_any_element()
        };
        let menu = new
            .picker
            .as_ref()
            .map(|picker| self.picker_panel(new, picker, cx));
        Some(
            div()
                .relative()
                .flex_1()
                .min_w(style::r(400.))
                .flex()
                .items_center()
                .justify_end()
                .gap(style::space::S6)
                .child(prefix)
                .child(body)
                .children(menu.map(|m| div().absolute().top_0().right_0().child(m)))
                .into_any_element(),
        )
    }

    /// Why the new worktree can't start, under the composer's head, and
    /// what to do about it.
    pub(super) fn new_worktree_error(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let new = self.launch.new.as_ref()?;
        let link = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .cursor_pointer()
                .text_color(style::accent())
                .hover(|s| s.underline())
                .child(label)
        };
        let (why, fixes): (SharedString, Vec<AnyElement>) = match self.problem(cx) {
            Some(Problem::Invalid(name)) => (
                format!("{name} isn't a valid branch name.").into(),
                Vec::new(),
            ),
            Some(Problem::HasWorktree(name, at)) => (
                format!("{name} already has a worktree.").into(),
                vec![
                    link("launch-open", "Open it")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.launch_pick(Pick::Worktree(at.clone()), window, cx)
                        }))
                        .into_any_element(),
                ],
            ),
            Some(Problem::BranchOnly(name)) => (
                format!("{name} exists as a branch with no worktree.").into(),
                vec![
                    link("launch-reuse", "Use that branch")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let branch = Existing::local(name.clone());
                            this.launch_pick(Pick::Existing(branch), window, cx)
                        }))
                        .into_any_element(),
                ],
            ),
            None => (new.error.clone()?.into(), Vec::new()),
        };
        let mut fixes = fixes;
        if self.problem(cx).is_some() {
            fixes.push(
                link("launch-rename", "Choose another name")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(new) = &this.launch.new {
                            new.branch
                                .update(cx, |e, cx| e.focus_and_select_all(window, cx));
                        }
                    }))
                    .into_any_element(),
            );
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .px(style::space::S14)
                .py(style::space::S6)
                .border_b_1()
                .border_color(style::border())
                .ty(style::ty::CAPTION)
                .text_color(style::text2())
                .bg(style::mix(style::wait(), 0.07, style::panel()))
                .child(div().flex_1().min_w_0().child(why))
                .children(fixes)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_pending_form_waits_while_a_prompt_is_in_the_outbox(cx: &mut gpui::TestAppContext) {
        use crate::chat::tests::{asked, facts, live, serve_live};
        let mut sending = live(1, "");
        sending.outbox.push(chasm_protocol::OutboxRow {
            intent_id: "dispatch".into(),
            kind: "user".into(),
            status: chasm_protocol::OutboxStatus::Pending,
            created_ms: 0,
            text: Some("hello".into()),
            attachments: vec![],
            action: None,
        });
        let (chat, cx) = asked(cx, sending);
        chat.update(cx, |chat, cx| {
            let mut session = facts(chasm_model::Harness::Claude, "/repo".into());
            session.blank = true;
            session.project = Some(ProjectId("p".into()));
            session.place = Some(Place::Main);
            chat.facts = Some(session);
            assert!(!chat.open_worktree_form(cx));
        });
        serve_live(cx, vec![(1, live(1, ""))], 1);
        chat.update(cx, |chat, cx| {
            assert!(chat.open_worktree_form(cx));
            assert!(chat.starts_worktree());
        });
    }

    /// Attachments go with the prompt, and the branch is still named on
    /// send from the prompt's text.
    #[gpui::test]
    fn attachments_start_a_worktree_named_on_send(cx: &mut gpui::TestAppContext) {
        use crate::chat::tests::{asked, live};
        let (chat, cx) = asked(cx, live(1, ""));
        let image = chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: None,
            layout: None,
            callouts: None,
        };
        chat.update(cx, |chat, cx| {
            chat.facts = Some(super::super::facts::Facts {
                harness: chasm_model::Harness::Claude,
                approvals: chasm_model::ApprovalMode::default(),
                run_approvals: None,
                model: None,
                mode: None,
                effort: None,
                defaults: Default::default(),
                blank: true,
                unprompted: true,
                limit: None,
                side_chat_of: None,
                harnesses: Vec::new(),
                other_account: None,
                last_harness: None,
                project: Some(ProjectId("p".into())),
                project_name: Some("p".into()),
                worktree: None,
                place: Some(Place::Main),
                cwd: String::new(),
                worktrees: Vec::new(),
                env_hint_hidden: false,
                setup: None,
            });
            assert!(chat.toggle_new_worktree(cx));
            let session = chat.session;
            chat.actions.update(cx, |a, cx| {
                a.edited(session, "Fix the login page", cx);
                a.set_attachments(session, vec![image.clone()], cx);
            });
            assert!(chat.start_worktree(cx));
            let new = chat.launch.new.as_ref().expect("still starting");
            assert_eq!(new.error, None);
            assert!(new.op.is_some());
            // The draft went with the create: it can't change meanwhile.
            assert!(chat.launching());
            assert!(chat.editor.read(cx).is_read_only());
        });
        let acted = cx.update(|_, cx| crate::sync::SyncHub::global(cx).read(cx).acted().to_vec());
        match acted.last().map(|(_, a)| a) {
            Some(Action::CreateWorktree {
                name,
                prompt,
                attachments,
                agent,
                ..
            }) => {
                assert_eq!(name, "");
                assert_eq!(prompt.as_deref(), Some("Fix the login page"));
                assert_eq!(attachments, &[image]);
                assert!(agent);
            }
            other => panic!("{other:?}"),
        }
    }

    fn blank(chat: &mut ChatView, cx: &mut Context<ChatView>) {
        let mut session = crate::chat::tests::facts(chasm_model::Harness::Claude, "/repo".into());
        session.blank = true;
        session.project = Some(ProjectId("p".into()));
        session.place = Some(Place::Main);
        chat.facts = Some(session);
        assert!(chat.toggle_new_worktree(cx));
    }

    #[gpui::test]
    fn a_picked_branch_is_checked_out_as_it_is_and_needs_no_prompt(cx: &mut gpui::TestAppContext) {
        use crate::chat::tests::{asked, live};
        let (chat, cx) = asked(cx, live(1, ""));
        chat.update(cx, |chat, cx| {
            blank(chat, cx);
            // Nothing says what to start on yet.
            assert!(!chat.starts_without_prompt(cx));
            assert!(chat.start_worktree(cx));
            let new = chat.launch.new.as_ref().unwrap();
            assert_eq!(new.error.as_deref(), Some("Write a prompt to start with."));

            // A base set before is not sent with a branch that exists.
            let base = new.base.clone();
            base.update(cx, |e, cx| e.set_text("old", cx));
            let picked = Picked::Branch(crate::branch_picker::Branch {
                name: "origin/fix/search".into(),
                remote: Some("origin".into()),
                author: "Ada".into(),
                at_ms: None,
                pull: Some(7),
            });
            chat.branch_picked(&picked, cx);
            assert!(chat.starts_without_prompt(cx));
            let shown = chat.launch.new.as_ref().unwrap().existing.clone().unwrap();
            assert_eq!(shown.says(0), "checks out the remote branch · Ada");
            assert!(chat.start_worktree(cx));
        });
        let acted = cx.update(|_, cx| crate::sync::SyncHub::global(cx).read(cx).acted().to_vec());
        match acted.last().map(|(_, a)| a) {
            Some(Action::CreateWorktree {
                name,
                base,
                pr,
                prompt,
                agent,
                ..
            }) => {
                assert_eq!(name, "origin/fix/search");
                assert_eq!((base, pr, prompt), (&None, &None, &None));
                assert!(agent);
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_pull_requests_worktree_takes_the_chosen_model_and_effort(cx: &mut gpui::TestAppContext) {
        use crate::chat::tests::{asked, live};
        let (chat, cx) = asked(cx, live(1, ""));
        chat.update(cx, |chat, cx| {
            blank(chat, cx);
            let facts = chat.facts.as_mut().expect("set by blank");
            facts.model = Some("sonnet".into());
            facts.effort = Some("high".into());
            let session = chat.session;
            chat.actions
                .update(cx, |a, cx| a.edited(session, "Review it", cx));
            let new = chat.launch.new.as_ref().expect("starting");
            new.branch.update(cx, |e, cx| e.set_text("#45", cx));
            assert!(chat.start_worktree(cx));
        });
        let acted = cx.update(|_, cx| crate::sync::SyncHub::global(cx).read(cx).acted().to_vec());
        match acted.last().map(|(_, a)| a) {
            Some(Action::CreateWorktree {
                pr, model, effort, ..
            }) => {
                assert!(pr.is_some());
                assert_eq!(model.as_deref(), Some("sonnet"));
                assert_eq!(effort.as_deref(), Some("high"));
            }
            other => panic!("{other:?}"),
        }
    }

    /// The session's own state can come before its timeline, and nothing
    /// is sent until both have.
    #[gpui::test]
    fn a_prefill_waits_until_actions_can_go(cx: &mut gpui::TestAppContext) {
        use crate::chat::tests::{facts, live, mount_split, serve_live, serve_timeline};
        let (chats, cx) = mount_split(cx);
        let chat = chats[0].clone();
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let prefill = Prefill {
            harness: Some(chasm_model::Harness::Claude),
            model: None,
            effort: None,
            prompt: "Fix it".into(),
            worktree: true,
            issue: Some(Issue {
                number: 7,
                title: "It breaks".into(),
            }),
            pull: None,
            send: true,
            last_picked: false,
        };
        let fill = |cx: &mut gpui::VisualTestContext| {
            chat.update(cx, |chat, cx| {
                let mut session = facts(chasm_model::Harness::Claude, "/repo".into());
                session.blank = true;
                session.project = Some(ProjectId("p".into()));
                session.place = Some(Place::Main);
                chat.facts = Some(session);
                assert!(chat.live_ref(cx).is_some());
                chat.prefill(&prefill, cx)
            })
        };
        assert!(!fill(cx));
        for n in 1..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        assert!(fill(cx));
        let created = cx.update(|_, cx| {
            let hub = crate::sync::SyncHub::global(cx).read(cx);
            (hub.acted().iter())
                .filter(|(_, a)| matches!(a, Action::CreateWorktree { issue: Some(7), .. }))
                .count()
        });
        assert_eq!(created, 1);
    }

    #[gpui::test]
    fn the_menu_finds_branches_and_hands_what_is_typed_to_the_picker(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat::tests::{asked, live};
        let (chat, cx) = asked(cx, live(1, ""));
        let queries = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let queries = queries.clone();
            cx.subscribe(&chat, move |_, pick: &PickBranch, _| {
                queries.borrow_mut().push(pick.query.clone())
            })
            .detach();
        });
        let branch = |name: &str, remote: Option<&str>| CheckoutBranch {
            name: name.into(),
            remote: remote.map(str::to_owned),
            author: "Ada".into(),
            at_ms: Some(0),
        };
        let labels = |chat: &ChatView, cx: &App| -> Vec<String> {
            (chat.picker_rows(cx).into_iter())
                .filter(|r| r.pick.is_some())
                .map(|r| r.label)
                .collect()
        };
        chat.update_in(cx, |chat, window, cx| {
            blank(chat, cx);
            let req = chat.launch.new.as_ref().unwrap().branches.req.unwrap();
            let body = Ok(FetchBody::CheckoutBranches {
                github: false,
                base: Some("main".into()),
                branches: vec![
                    branch("origin/fix/search", Some("origin")),
                    branch("main", None),
                ],
                unreachable: vec![],
            });
            chat.launch_fetched(&Fetched { req, body }, cx);
            assert_eq!(
                chat.base_branches(chat.launch.new.as_ref().unwrap()),
                ["main"]
            );
            chat.open_picker(Kind::Location, window, cx);
            let filter = chat.launch.new.as_ref().unwrap().filter.clone();
            filter.update(cx, |f, cx| f.set_text("search", cx));
            assert_eq!(
                labels(chat, cx),
                ["origin/fix/search", "New worktree", FROM_PICKER]
            );
            filter.update(cx, |f, cx| f.set_text("12", cx));
            assert_eq!(labels(chat, cx), ["Pull request #12", FROM_PICKER]);
            chat.picker_move(1, cx);
            chat.picker_pick(&PickerPick, window, cx);
            assert!(chat.launch.new.as_ref().unwrap().picker.is_none());
        });
        assert_eq!(*queries.borrow(), ["#12"]);
    }

    #[test]
    fn the_branch_pickers_entry_is_found_by_its_own_words() {
        assert!(names_from_picker("from"));
        assert!(names_from_picker("From branch"));
        assert!(!names_from_picker("f"));
        assert!(!names_from_picker("from-cache"));
        assert!(!names_from_picker("branch"));
        assert!(!names_from_picker(""));
    }
}
