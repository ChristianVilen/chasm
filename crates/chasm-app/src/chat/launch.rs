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

use chasm_core::fuzzy::{self, Rank};
use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::{ActionId, Harness, SessionId};
use chasm_protocol::{
    Action, CheckoutBranch, FetchBody, FetchError, FetchId, FetchReq, ProjectId, SendMode,
    WorktreeOpRow, WorktreeRef,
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
use crate::remote_launch::{
    CurrentFiles, LaunchChoice, LaunchPlace as CrossHostTarget, RemoteLaunchCoordinator,
    RemoteLaunchPhase, TrackedLaunch,
};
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

/// Emitted when the user picks **Use current files** for a remote server from
/// the new-agent composer location picker.
#[derive(Clone, Debug)]
pub struct UseCurrentFilesRequested {
    pub server_id: crate::hosts::ServerId,
    pub prompt: String,
    pub agent: chasm_protocol::LaunchAgent,
    /// The server's project and what was sent there, when a launch that
    /// failed is tried again.
    pub again: Option<(ProjectId, CurrentFiles)>,
}

impl EventEmitter<UseCurrentFilesRequested> for ChatView {}

/// Emitted when the user opens the worktree a launch that failed left on a
/// server.
#[derive(Clone, Debug)]
pub struct OpenLeftWorktree {
    pub server_id: crate::hosts::ServerId,
    pub worktree: chasm_protocol::WorktreeRef,
}

impl EventEmitter<OpenLeftWorktree> for ChatView {}

/// Emitted after switching a blank draft's destination to `This Mac` succeeds
/// so the window activates the local host and focuses the created session or
/// worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalDraftSwitched {
    Session(SessionId),
    Worktree(chasm_protocol::WorktreeRef),
}

impl EventEmitter<LocalDraftSwitched> for ChatView {}

/// A selected destination for an unsent draft session, which may target a
/// different host from the one holding the draft itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CrossHostDestination {
    pub host: crate::hosts::HostId,
    pub host_name: String,
    pub project: ProjectId,
    pub project_name: String,
    pub target: CrossHostTarget,
    /// Validation errors against the chosen host's reported capabilities.
    /// Non-empty blocks Send until resolved.
    pub validation: Vec<String>,
}

impl CrossHostDestination {
    /// Where on the host the agent starts, without the host's name.
    pub(super) fn place(&self) -> String {
        match &self.target {
            CrossHostTarget::Existing {
                branch: Some(b), ..
            } => format!("{} › {b}", self.project_name),
            CrossHostTarget::Existing { path, .. } => {
                let leaf = std::path::Path::new(path)
                    .file_name()
                    .map_or(path.as_str(), |n| n.to_str().unwrap_or(path.as_str()));
                format!("{} › {leaf}", self.project_name)
            }
            CrossHostTarget::NewWorktree { base: Some(b), .. } => format!("From {b}"),
            CrossHostTarget::NewWorktree { .. } => "From main".to_owned(),
            CrossHostTarget::CurrentFiles(_) => format!("{} › current files", self.project_name),
        }
    }

    pub(super) fn summary(&self) -> String {
        match &self.target {
            CrossHostTarget::Existing {
                branch: Some(b), ..
            } => {
                format!("{} › {} / {b}", self.host_name, self.project_name)
            }
            CrossHostTarget::Existing { path, .. } => {
                let leaf = std::path::Path::new(path)
                    .file_name()
                    .map_or(path.as_str(), |n| n.to_str().unwrap_or(path.as_str()));
                format!("{} › {} / {leaf}", self.host_name, self.project_name)
            }
            CrossHostTarget::NewWorktree { base: Some(b), .. } => {
                format!("{} › From {b}", self.host_name)
            }
            CrossHostTarget::NewWorktree { .. } => {
                format!("{} › From main", self.host_name)
            }
            CrossHostTarget::CurrentFiles(files) => {
                format!("{} › {}", self.host_name, files.branch)
            }
        }
    }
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
    destination: Option<CrossHostDestination>,
    /// Last remote launch initiated from this draft session.
    active_remote_launch: Option<chasm_protocol::LaunchRequestId>,
    /// Inline error when a remote launch validation/submission fails before
    /// reaching `RemoteLaunchCoordinator`.
    remote_error: Option<String>,
    /// What of it the destination's host had against the launch, which may
    /// change with the host.
    host_refused: Option<HostRefusal>,
    /// Whether that is about the attachments, so that it goes with them.
    attachments_refused: bool,
    /// Prevents double-submitting while switching a draft to `This Mac`.
    pending_local_switch: bool,
    /// The user went from the form to set the project's worktrees up.
    setting_up: bool,
}

/// A [`Launch::remote_error`] that the destination's host has a part in.
struct HostRefusal {
    /// The whole error as it was set.
    shown: String,
    /// What else of it there is, which doesn't change with the host.
    others: Vec<String>,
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
    /// It only holds the location list, opened while the prompt was to run
    /// elsewhere, and goes with the list unless a new worktree is chosen.
    listed: bool,
    /// The pull request to start on, instead of a branch.
    pull: Option<Chosen>,
    /// The existing branch to check out, instead of making one.
    existing: Option<Existing>,
    /// The create on its way, and so the operation it runs as.
    op: Option<ActionId>,
    /// The create names its branch before its operation starts.
    naming: bool,
    /// The create made its agent: its operation as it was then, which the
    /// head goes on showing until the agent's chat takes this one's place.
    started: Option<Option<Box<WorktreeOpRow>>>,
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
    CrossHost(CrossHostDestination),
    UseCurrentFiles(crate::hosts::ServerId),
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

#[derive(Clone)]
struct PickRow {
    pick: Option<Pick>,
    icon: Option<Icon>,
    mono: bool,
    label: String,
    detail: Option<String>,
    /// The machine it is on, a server or this one, by name, where the list
    /// has several.
    host: Option<(bool, String)>,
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
            host: None,
            checked: false,
        }
    }

    fn on(mut self, remote: bool, host: &str) -> Self {
        self.host = Some((remote, host.to_owned()));
        self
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
            || self.turn_on_form(cx)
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
        if prefill.worktree && !self.starts_worktree() && !self.turn_on_form(cx) {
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
        if !self.can_start_worktree(cx) {
            return false;
        }
        // It is on its way.
        if self.launching() || self.remote_launch_in_flight(cx) {
            return true;
        }
        let elsewhere = self.destination(cx).is_some();
        self.place_chosen(cx);
        if self.starts_worktree() && !elsewhere {
            self.dismiss_worktree_form(cx);
            cx.notify();
            return true;
        }
        self.turn_on_form(cx)
    }

    fn can_start_worktree(&self, cx: &App) -> bool {
        self.mode == Mode::Active
            && self.blank_facts(cx).is_some_and(|f| {
                f.project.is_some() && matches!(f.place, Some(Place::Main | Place::Worktree))
            })
    }

    /// Starts in a new worktree from now on. `false` where it can't.
    fn turn_on_form(&mut self, cx: &mut Context<Self>) -> bool {
        if self.starts_worktree() {
            return true;
        }
        if !self.build_form(cx) {
            return false;
        }
        if let Some(new) = &mut self.launch.new {
            new.listed = false;
        }
        cx.emit(WorktreeFormChanged(true));
        cx.notify();
        true
    }

    /// Makes the form if there is none. `false` where there can't be one.
    fn build_form(&mut self, cx: &mut Context<Self>) -> bool {
        if self.launch.new.is_some() {
            return true;
        }
        if !self.can_start_worktree(cx) {
            return false;
        }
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
                && let Some(picker) = this.launch.new.as_mut().and_then(|n| n.picker.as_mut())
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
            listed: true,
            pull: None,
            existing: None,
            op: None,
            naming: false,
            started: None,
            stopping: false,
            error: None,
            branches: Remote::default(),
            default: None,
            missing: env_hint::Missing::default(),
        });
        self.ask_branches(cx);
        self.ask_missing_env(cx);
        true
    }

    /// Lets go of where a launch that failed or a choice made earlier would
    /// run: the user has chosen another place.
    fn place_chosen(&mut self, cx: &mut Context<Self>) {
        self.launch.destination = None;
        self.launch.remote_error = None;
        let (host, session) = (self.host_id(cx), self.session);
        if let Some(coord) = RemoteLaunchCoordinator::try_global(cx) {
            coord.update(cx, |c, cx| c.forget_failed(&host, session, cx));
        }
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
        self.launch.new.as_ref().is_some_and(|new| !new.listed)
    }

    #[cfg(test)]
    pub(crate) fn lists_locations(&self) -> bool {
        (self.launch.new.as_ref())
            .and_then(|new| new.picker.as_ref())
            .is_some_and(|picker| picker.kind == Kind::Location)
    }

    /// Whether the composer's send starts another session than this one.
    pub(super) fn starts_elsewhere(&self, cx: &App) -> bool {
        self.starts_worktree() || self.destination(cx).is_some()
    }

    pub(super) fn kept_worktree_form(&self, cx: &App) -> Option<KeptForm> {
        let Some(new) = self.launch.new.as_ref().filter(|new| !new.listed) else {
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
        if self.kept_form.is_none() {
            self.kept_form = self.failed_form(cx);
        }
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

    /// The form a launch on the draft's own server was sent from, once it
    /// failed and the form is gone: its name may be what has to change.
    fn failed_form(&self, cx: &App) -> Option<KeptForm> {
        if self.starts_worktree() || self.launch.destination.is_some() {
            return None;
        }
        self.blank_facts(cx)?;
        let failed = self.tried_launch(cx).filter(|l| l.phase.failed())?;
        if !self.form_says(&failed, cx) {
            return None;
        }
        match failed.choice?.place {
            CrossHostTarget::NewWorktree { base, name, .. } => Some(KeptForm {
                branch: name.unwrap_or_default(),
                base: base.unwrap_or_default(),
                pull: None,
                existing: None,
            }),
            _ => None,
        }
    }

    /// Whether the draft's own form can say where `launch` went: to a new
    /// worktree of the draft's project, on its machine.
    fn form_says(&self, launch: &TrackedLaunch, cx: &App) -> bool {
        self.host_id(cx).remote_id() == Some(&launch.server_id)
            && launch.choice.as_ref().is_some_and(|choice| {
                matches!(choice.place, CrossHostTarget::NewWorktree { .. })
                    && self.project_id().as_ref() == Some(&choice.project)
            })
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
                new.started = None;
                new.stopping = false;
            }
        }
        let locked = self.composer_locked(cx);
        self.editor
            .update(cx, |editor, cx| editor.set_read_only(locked, cx));
    }

    /// Whether the create made its agent, whose chat is on its way.
    pub(super) fn handing_over(&self) -> bool {
        (self.launch.new.as_ref()).is_some_and(|n| n.started.is_some())
    }

    /// Unlocks the composer once the draft it showed for the agent's chat
    /// to take over is let go of, as when that chat can't be shown.
    pub(super) fn unlock_if_let_go(&mut self, cx: &mut Context<Self>) {
        if self.handing_over() && !self.actions.read(cx).shows_used(self.session) {
            self.set_launch_op(None, cx);
            self.dismiss_worktree_form(cx);
        }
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
    pub(super) fn picker_owner(&self, cx: &Context<Self>) -> (gpui::EntityId, &'static str) {
        (cx.entity_id(), "launch-picker")
    }

    /// Closes the menu, whichever is open.
    pub(super) fn close_launch_picker(&mut self) {
        if let Some(new) = &mut self.launch.new {
            new.picker = None;
        }
        self.launch.new.take_if(|new| new.listed);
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
        self.close_launch_picker();
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Whether this session is an unsent draft eligible to pick or switch its
    /// destination host/worktree. Existing sessions (active turn, completed
    /// turn, pending approval) always have a fixed host.
    pub(super) fn can_choose_destination(&self, cx: &App) -> bool {
        if self.mode != Mode::Active
            || self.answering.is_some()
            || self.launching()
            || self.remote_launch_in_flight(cx)
        {
            return false;
        }
        self.blank_facts(cx).is_some()
    }

    pub(super) fn remote_launch_in_flight(&self, cx: &App) -> bool {
        let Some(coord) = crate::remote_launch::RemoteLaunchCoordinator::try_global(cx) else {
            return false;
        };
        let host = self.host_id(cx);
        let coord = coord.read(cx);
        if let Some(id) = self.launch.active_remote_launch
            && let Some(entry) = coord.get(id)
        {
            return entry.phase.is_in_flight();
        }
        coord
            .for_origin(&host, self.session)
            .is_some_and(|e| e.phase.is_in_flight())
    }

    pub(super) fn remote_launch_settled(&self, cx: &App) -> bool {
        let Some(coord) = crate::remote_launch::RemoteLaunchCoordinator::try_global(cx) else {
            return false;
        };
        let host = self.host_id(cx);
        coord.read(cx).origin_settled(&host, self.session)
    }

    /// The draft's last launch on a server, unless it got through.
    fn tried_launch(&self, cx: &App) -> Option<TrackedLaunch> {
        if self.facts.is_some() && self.blank_facts(cx).is_none() {
            return None;
        }
        self.last_launch(cx).filter(|l| l.phase.session().is_none())
    }

    fn last_launch(&self, cx: &App) -> Option<TrackedLaunch> {
        let coord = RemoteLaunchCoordinator::try_global(cx)?;
        let coord = coord.read(cx);
        (self.launch.active_remote_launch)
            .and_then(|id| coord.get(id))
            .or_else(|| coord.for_origin(&self.host_id(cx), self.session))
            .cloned()
    }

    /// Where the send goes, if the user chose a place in the location list:
    /// that of the last launch until it gets through or another is chosen.
    pub(super) fn destination(&self, cx: &App) -> Option<CrossHostDestination> {
        let tried = self.tried_launch(cx).and_then(|launch| {
            // The form can be changed.
            if self.starts_worktree() && self.form_says(&launch, cx) {
                return None;
            }
            let host = crate::hosts::HostId::Remote(launch.server_id);
            let choice = launch.choice?;
            Some(CrossHostDestination {
                host,
                host_name: launch.host_name,
                project: choice.project,
                project_name: choice.project_name,
                target: choice.place,
                validation: Vec::new(),
            })
        });
        tried.or_else(|| self.launch.destination.clone())
    }

    /// Whether a launch failed that doesn't say where it was to run, as those
    /// of versions that didn't keep it.
    fn place_unknown(&self, cx: &App) -> bool {
        !self.starts_elsewhere(cx)
            && (self.tried_launch(cx)).is_some_and(|l| l.phase.failed() && l.choice.is_none())
    }

    /// Re-validates the currently selected cross-host destination against that
    /// host's reported capabilities without mutating draft text.
    pub(super) fn revalidate_destination(&mut self, cx: &App) {
        let (Some(facts), Some(dest)) = (&self.facts, self.destination(cx)) else {
            return;
        };
        let issues = validate_destination_for_host(&dest, facts, cx);
        let cleared = issues.is_empty();
        if let Some(slot) = &mut self.launch.destination {
            slot.validation = issues;
        }
        if cleared {
            self.launch.remote_error = None;
        }
    }

    /// Says again what the destination's host has against the launch, as the
    /// host changed, and whether it had anything. Any other error stays.
    pub(super) fn host_changed(&mut self, cx: &App) -> bool {
        let Some(refusal) = self.launch.host_refused.take() else {
            return false;
        };
        if self.launch.remote_error.as_ref() != Some(&refusal.shown) {
            return false;
        }
        let dest = (self.facts.as_ref()).and_then(|facts| {
            let dest = self.destination(cx)?;
            Some(validate_destination_for_host(&dest, facts, cx))
        });
        let Some(issues) = dest else {
            self.launch.host_refused = Some(refusal);
            return false;
        };
        self.refuse_for_host(issues, refusal.others);
        true
    }

    /// Shows the `issues` the destination's host has with the launch, and
    /// the `others`.
    fn refuse_for_host(&mut self, issues: Vec<String>, others: Vec<String>) {
        let all: Vec<String> = issues.iter().chain(&others).cloned().collect();
        let shown = (!all.is_empty()).then(|| all.join(" "));
        if let Some(slot) = &mut self.launch.destination {
            slot.validation = all;
        }
        self.launch.host_refused = (shown.clone())
            .filter(|_| !issues.is_empty())
            .map(|shown| HostRefusal { shown, others });
        self.launch.remote_error = shown;
    }

    /// Takes back that the attachments can't go once there are none.
    pub(super) fn recheck_attachments(&mut self, cx: &App) {
        let attached = (self.actions.read(cx).draft(self.session))
            .is_some_and(|d| !d.attachments().is_empty());
        if self.launch.attachments_refused && !attached {
            self.launch.attachments_refused = false;
            self.launch.remote_error = None;
            if let Some(dest) = &mut self.launch.destination {
                dest.validation.clear();
            }
        }
    }

    /// The effective destination host of this unsent draft.
    pub(super) fn effective_destination_host(&self, cx: &App) -> crate::hosts::HostId {
        self.destination(cx)
            .map(|d| d.host)
            .unwrap_or_else(|| self.host_id(cx))
    }

    /// Whether sending goes through [`Self::submit_destination`]. A draft that
    /// stays on its own machine doesn't, on a server either: it is sent, or
    /// starts its worktree, through the chat's own hub.
    pub(super) fn should_submit_destination(&self, cx: &App) -> bool {
        self.destination(cx).is_some() || self.place_unknown(cx)
    }

    /// Whether the composer's text can't be edited now.
    pub(super) fn composer_locked(&self, cx: &App) -> bool {
        self.mode != Mode::Active
            || self.launching()
            || self.remote_launch_in_flight(cx)
            || self.remote_launch_settled(cx)
    }
}

/// One validation problem preventing a destination launch submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LaunchProblem {
    pub message: String,
}

impl LaunchProblem {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Whether a prompt on `source_host` can go to `dest_host` with what is
/// attached to it. This machine's files are copied to a server that a prompt
/// goes to; a server's aren't copied anywhere.
pub(super) fn validate_attachment_origin(
    source_host: &crate::hosts::HostId,
    dest_host: &crate::hosts::HostId,
    attachments: &[chasm_model::Attachment],
) -> Result<(), LaunchProblem> {
    if source_host != dest_host && !source_host.is_local() && !attachments.is_empty() {
        let message = if dest_host.is_local() {
            format!(
                "Remove remote attachments before switching to {}.",
                crate::hosts::local_name_in_text()
            )
        } else {
            "Remove the attachments before starting on another server.".to_owned()
        };
        return Err(LaunchProblem::new(message));
    }
    Ok(())
}

/// Inputs to the GPUI-independent [`plan_submission`] planner.
pub(super) struct SubmissionInput<'a> {
    pub source_host: &'a crate::hosts::HostId,
    pub dest: &'a CrossHostDestination,
    pub source_worktree_path: Option<&'a str>,
    pub prompt: &'a str,
    pub attachments: &'a [chasm_model::Attachment],
    pub capability_issues: &'a [String],
}

/// Pure execution plan produced by [`plan_submission`] for a validated draft
/// submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SubmissionPlan {
    /// Send in the draft's own session, on whichever host it is.
    SameWorktree,
    /// Create a new local worktree via the local shell's `Actions`.
    LocalNewWorktreeHere {
        project: ProjectId,
        start: Option<String>,
        base: Option<String>,
        name: Option<String>,
        prompt: String,
        attachments: Vec<chasm_model::Attachment>,
    },
    /// Create a new local worktree from a remote draft (no attachments).
    LocalNewWorktreeSwitch {
        project: ProjectId,
        start: Option<String>,
        base: Option<String>,
        name: Option<String>,
        prompt: String,
    },
    /// Create a local session in an existing worktree and optionally send the
    /// prompt.
    LocalExistingSwitch {
        path: String,
        prompt: String,
        attachments: Vec<chasm_model::Attachment>,
    },
    /// Submit a durable remote launch via `RemoteLaunchCoordinator`.
    RemoteLaunch {
        server_id: crate::hosts::ServerId,
        project: ProjectId,
        target: chasm_protocol::LaunchTarget,
        prompt: String,
        attachments: Vec<chasm_model::Attachment>,
    },
    /// Check the worktree's files and send them again.
    SendFilesAgain {
        server_id: crate::hosts::ServerId,
        project: ProjectId,
        files: CurrentFiles,
        prompt: String,
    },
}

/// The mode the composer shows the agent starting in, if one is chosen or
/// configured; without one, it starts as its machine is set up.
fn chosen_mode(facts: &super::facts::Facts) -> Option<chasm_model::AgentMode> {
    use chasm_model::{AgentMode, ApprovalMode};
    if !facts.caps().approvals_mode {
        return facts.mode;
    }
    // As the mode's menu reads them, approvals lead.
    match (facts.approvals, facts.mode) {
        (ApprovalMode::Skip, None) => None,
        (ApprovalMode::Skip, Some(_)) => Some(AgentMode::Bypass),
        (ApprovalMode::Ask, None | Some(AgentMode::Bypass)) => Some(AgentMode::Default),
        (ApprovalMode::Ask, mode) => mode,
    }
}

fn launch_agent(facts: &super::facts::Facts) -> chasm_protocol::LaunchAgent {
    chasm_protocol::LaunchAgent {
        harness: facts.harness,
        profile: None,
        model: facts.model.clone(),
        effort: facts.effort.clone(),
        mode: chosen_mode(facts),
        approvals: Some(facts.approvals),
        tier: None,
        confirm_tier: false,
    }
}

/// Validates prompt presence, host capabilities, and attachment ownership
/// before producing a [`SubmissionPlan`].
pub(super) fn plan_submission(
    input: SubmissionInput<'_>,
) -> Result<SubmissionPlan, Vec<LaunchProblem>> {
    let mut problems = Vec::new();
    let trimmed = input.prompt.trim();
    if trimmed.is_empty() && input.attachments.is_empty() {
        problems.push(LaunchProblem::new("Write a prompt to start with."));
    }
    for issue in input.capability_issues {
        problems.push(LaunchProblem::new(issue.clone()));
    }
    if let Err(problem) =
        validate_attachment_origin(input.source_host, &input.dest.host, input.attachments)
    {
        problems.push(problem);
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let same_host = input.source_host == &input.dest.host;
    let forwarded_attachments = input.attachments.to_vec();
    if same_host
        && let CrossHostTarget::Existing { path, .. } = &input.dest.target
        && input.source_worktree_path == Some(path.as_str())
    {
        return Ok(SubmissionPlan::SameWorktree);
    }
    let prompt = trimmed.to_owned();
    match &input.dest.host {
        crate::hosts::HostId::Local => match &input.dest.target {
            CrossHostTarget::NewWorktree { start, base, name } => {
                if input.source_host.is_local() {
                    Ok(SubmissionPlan::LocalNewWorktreeHere {
                        project: input.dest.project.clone(),
                        start: start.clone(),
                        base: base.clone(),
                        name: name.clone(),
                        prompt,
                        attachments: forwarded_attachments,
                    })
                } else {
                    Ok(SubmissionPlan::LocalNewWorktreeSwitch {
                        project: input.dest.project.clone(),
                        start: start.clone(),
                        base: base.clone(),
                        name: name.clone(),
                        prompt,
                    })
                }
            }
            CrossHostTarget::Existing { path, .. } => Ok(SubmissionPlan::LocalExistingSwitch {
                path: path.clone(),
                prompt,
                attachments: forwarded_attachments,
            }),
            CrossHostTarget::CurrentFiles(_) => {
                Err(vec![LaunchProblem::new("The files are on this machine.")])
            }
        },
        crate::hosts::HostId::Remote(server_id) => {
            let target = match &input.dest.target {
                CrossHostTarget::Existing { path, .. } => {
                    chasm_protocol::LaunchTarget::Existing { path: path.clone() }
                }
                CrossHostTarget::NewWorktree { start, base, name } => {
                    chasm_protocol::LaunchTarget::NewWorktree {
                        start: start.clone(),
                        base: base.clone(),
                        name: name.clone(),
                    }
                }
                CrossHostTarget::CurrentFiles(files) => {
                    return Ok(SubmissionPlan::SendFilesAgain {
                        server_id: server_id.clone(),
                        project: input.dest.project.clone(),
                        files: files.clone(),
                        prompt,
                    });
                }
            };
            Ok(SubmissionPlan::RemoteLaunch {
                server_id: server_id.clone(),
                project: input.dest.project.clone(),
                target,
                prompt,
                attachments: forwarded_attachments,
            })
        }
    }
}

impl ChatView {
    fn execute_local_switch_worktree(
        &mut self,
        local_handle: crate::hosts::HostHandle,
        project: ProjectId,
        action: Action,
        submitted_text: String,
        cx: &mut Context<Self>,
    ) {
        if self.launch.pending_local_switch {
            return;
        }
        self.launch.pending_local_switch = true;
        self.launch.remote_error = None;
        let me = cx.weak_entity();
        local_handle.hub().update(cx, |hub, _| {
            hub.act_then(action, me, move |this, _, res, cx| {
                this.launch.pending_local_switch = false;
                match res {
                    chasm_protocol::ActResult::Done {
                        created: Some(chasm_protocol::Created::Worktree { path, session, .. }),
                        ..
                    } => {
                        this.clear_draft_if_unchanged(&submitted_text, &[], cx);
                        this.launch.remote_error = None;
                        this.close_launch_picker();
                        if let Some(sid) = session {
                            cx.emit(LocalDraftSwitched::Session(sid));
                        } else {
                            cx.emit(LocalDraftSwitched::Worktree(chasm_protocol::WorktreeRef {
                                project,
                                path,
                            }));
                        }
                    }
                    chasm_protocol::ActResult::Done { .. } => {
                        this.launch.remote_error = Some(
                            "Local worktree was not created. Your draft is preserved.".to_owned(),
                        );
                    }
                    chasm_protocol::ActResult::Rejected { reason } => {
                        this.launch.remote_error = Some(crate::actions::draft::describe(&reason));
                    }
                }
                cx.notify();
            });
        });
    }

    fn execute_local_existing_switch(
        &mut self,
        local_handle: crate::hosts::HostHandle,
        facts: &super::facts::Facts,
        path: String,
        prompt: String,
        send_attachments: Vec<chasm_model::Attachment>,
        cx: &mut Context<Self>,
    ) {
        if self.launch.pending_local_switch {
            return;
        }
        self.launch.pending_local_switch = true;
        self.launch.remote_error = None;
        let submitted_text = prompt.clone();
        let submitted_attachments = send_attachments.clone();
        let action = Action::NewSession {
            parent: None,
            cwd: path,
            harness: facts.harness,
            resume: None,
            fork: false,
            ask_approvals: matches!(facts.approvals, chasm_model::ApprovalMode::Ask),
            model: facts.model.clone(),
            effort: facts.effort.clone(),
            mode: chosen_mode(facts),
            last_picked: false,
        };
        let local_hub = local_handle.hub().clone();
        let me = cx.weak_entity();
        let me_send = me.clone();
        local_handle.hub().update(cx, |hub, _| {
            hub.act_then(action, me, move |this, _, res, cx| match res {
                chasm_protocol::ActResult::Done {
                    created:
                        Some(chasm_protocol::Created::Session {
                            session: new_session,
                        }),
                    ..
                } => {
                    if prompt.is_empty() && send_attachments.is_empty() {
                        this.launch.pending_local_switch = false;
                        this.clear_draft_if_unchanged(&submitted_text, &submitted_attachments, cx);
                        this.launch.remote_error = None;
                        this.close_launch_picker();
                        cx.emit(LocalDraftSwitched::Session(new_session));
                        cx.notify();
                        return;
                    }
                    let send = Action::Send {
                        session: new_session,
                        text: prompt,
                        attachments: send_attachments,
                        mode: chasm_protocol::SendMode::Queue,
                        consumes_draft_rev: None,
                        from: None,
                        no_report: false,
                    };
                    local_hub.update(cx, |hub, _| {
                        hub.act_then(send, me_send, move |this, _, send_res, cx| {
                            this.launch.pending_local_switch = false;
                            match send_res {
                                chasm_protocol::ActResult::Done { .. } => {
                                    this.clear_draft_if_unchanged(
                                        &submitted_text,
                                        &submitted_attachments,
                                        cx,
                                    );
                                    this.launch.remote_error = None;
                                    this.close_launch_picker();
                                    cx.emit(LocalDraftSwitched::Session(new_session));
                                }
                                chasm_protocol::ActResult::Rejected { reason } => {
                                    this.launch.remote_error =
                                        Some(crate::actions::draft::describe(&reason));
                                }
                            }
                            cx.notify();
                        });
                    });
                }
                chasm_protocol::ActResult::Done { .. } => {
                    this.launch.pending_local_switch = false;
                    this.launch.remote_error =
                        Some("Local session was not created. Your draft is preserved.".to_owned());
                    cx.notify();
                }
                chasm_protocol::ActResult::Rejected { reason } => {
                    this.launch.pending_local_switch = false;
                    this.launch.remote_error = Some(crate::actions::draft::describe(&reason));
                    cx.notify();
                }
            });
        });
    }

    /// Validates and submits the unsent draft to its explicit destination host.
    /// Always returns `true` once entered so a failed validation or local
    /// cross-host target never falls through to the source host.
    pub(super) fn submit_destination(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.should_submit_destination(cx) {
            return false;
        }
        if self.remote_launch_in_flight(cx) || self.remote_launch_settled(cx) {
            return true;
        }
        let Some(facts) = self.facts.clone() else {
            return true;
        };
        let prompt = self.draft_text(cx);
        let attachments = self
            .actions
            .read(cx)
            .draft(self.session)
            .map(|d| d.attachments().to_vec())
            .unwrap_or_default();
        let source_host = self.host_id(cx);
        let Some(dest) = self.destination(cx) else {
            self.launch.remote_error = Some("Choose where to run this first.".to_owned());
            cx.notify();
            return true;
        };
        let capability_issues = validate_destination_for_host(&dest, &facts, cx);
        let plan = match plan_submission(SubmissionInput {
            source_host: &source_host,
            dest: &dest,
            source_worktree_path: facts.worktree.as_ref().map(|(w, _)| w.path.as_str()),
            prompt: &prompt,
            attachments: &attachments,
            capability_issues: &capability_issues,
        }) {
            Ok(plan) => plan,
            Err(problems) => {
                let others = (problems.into_iter().map(|p| p.message))
                    .filter(|message| !capability_issues.contains(message))
                    .collect();
                self.refuse_for_host(capability_issues, others);
                self.launch.attachments_refused =
                    validate_attachment_origin(&source_host, &dest.host, &attachments).is_err();
                cx.notify();
                return true;
            }
        };

        match plan {
            SubmissionPlan::SameWorktree => {
                self.launch.destination = None;
                self.follow_destination(cx);
                let session = self.session;
                self.actions.update(cx, |a, cx| {
                    a.send(session, chasm_protocol::SendMode::Queue, cx)
                });
            }
            SubmissionPlan::LocalNewWorktreeHere {
                project,
                start,
                base,
                name,
                prompt,
                attachments,
            } => {
                let Some(local_handle) =
                    crate::hosts::HostRegistry::try_global(cx).map(|r| r.read(cx).local())
                else {
                    self.launch.remote_error = Some("Local host is unavailable.".to_owned());
                    cx.notify();
                    return true;
                };
                let action = Action::CreateWorktree {
                    start,
                    project,
                    name: name.unwrap_or_default(),
                    base,
                    pr: None,
                    prompt: (!prompt.is_empty()).then_some(prompt),
                    attachments,
                    agent: true,
                    harness: facts.harness,
                    from: None,
                    model: facts.model.clone(),
                    effort: facts.effort.clone(),
                    issue: None,
                    issue_title: None,
                    mode: chosen_mode(&facts),
                    last_picked: false,
                };
                let id = local_handle
                    .actions()
                    .update(cx, |a, cx| a.launch_worktree(self.session, action, cx));
                self.close_launch_picker();
                // The form follows the create.
                self.turn_on_form(cx);
                self.set_launch_op(Some(id), cx);
                self.launch.remote_error = None;
            }
            SubmissionPlan::LocalNewWorktreeSwitch {
                project,
                start,
                base,
                name,
                prompt,
            } => {
                let Some(local_handle) =
                    crate::hosts::HostRegistry::try_global(cx).map(|r| r.read(cx).local())
                else {
                    self.launch.remote_error = Some("Local host is unavailable.".to_owned());
                    cx.notify();
                    return true;
                };
                let action = Action::CreateWorktree {
                    start,
                    project: project.clone(),
                    name: name.unwrap_or_default(),
                    base,
                    pr: None,
                    prompt: (!prompt.is_empty()).then_some(prompt.clone()),
                    attachments: Vec::new(),
                    agent: true,
                    harness: facts.harness,
                    from: None,
                    model: facts.model.clone(),
                    effort: facts.effort.clone(),
                    issue: None,
                    issue_title: None,
                    mode: chosen_mode(&facts),
                    last_picked: false,
                };
                self.execute_local_switch_worktree(local_handle, project, action, prompt, cx);
            }
            SubmissionPlan::LocalExistingSwitch {
                path,
                prompt,
                attachments,
            } => {
                let Some(local_handle) =
                    crate::hosts::HostRegistry::try_global(cx).map(|r| r.read(cx).local())
                else {
                    self.launch.remote_error = Some("Local host is unavailable.".to_owned());
                    cx.notify();
                    return true;
                };
                self.execute_local_existing_switch(
                    local_handle,
                    &facts,
                    path,
                    prompt,
                    attachments,
                    cx,
                );
            }
            SubmissionPlan::SendFilesAgain {
                server_id,
                project,
                files,
                prompt,
            } => {
                self.launch.remote_error = None;
                cx.emit(UseCurrentFilesRequested {
                    server_id,
                    prompt,
                    agent: launch_agent(&facts),
                    again: Some((project, files)),
                });
            }
            SubmissionPlan::RemoteLaunch {
                server_id,
                project,
                target,
                prompt,
                attachments,
            } => {
                let Some(coord) = crate::remote_launch::RemoteLaunchCoordinator::try_global(cx)
                else {
                    self.launch.remote_error =
                        Some("Remote launch coordinator isn't available.".to_owned());
                    cx.notify();
                    return true;
                };
                let (store_id, channel) = {
                    let Some(reg) = crate::hosts::HostRegistry::try_global(cx) else {
                        self.launch.remote_error = Some("Host registry unavailable.".to_owned());
                        cx.notify();
                        return true;
                    };
                    let reg = reg.read(cx);
                    let Some(rec) = reg
                        .entry(&crate::hosts::HostId::Remote(server_id.clone()))
                        .and_then(|e| e.record())
                    else {
                        self.launch.remote_error =
                            Some(format!("{} is no longer registered.", dest.host_name));
                        cx.notify();
                        return true;
                    };
                    (rec.store_id.clone(), rec.channel.clone())
                };
                let choice = LaunchChoice {
                    project: project.clone(),
                    project_name: dest.project_name.clone(),
                    place: dest.target.clone(),
                };
                let request_id = chasm_protocol::LaunchRequestId(chasm_client::new_action_id());
                let launch = chasm_protocol::RemoteLaunch {
                    request_id,
                    store_id,
                    channel,
                    digest: None,
                    project,
                    target,
                    agent: launch_agent(&facts),
                    prompt,
                    attachments,
                    snapshot: None,
                    trust_setup: false,
                };
                let label = Some(dest.summary());
                match coord.update(cx, |c, cx| {
                    c.submit(
                        server_id,
                        launch,
                        Some((source_host, self.session)),
                        label,
                        Some(choice),
                        cx,
                    )
                }) {
                    Ok(req_id) => {
                        self.launch.active_remote_launch = Some(req_id);
                        self.launch.remote_error = None;
                        self.close_launch_picker();
                        self.editor
                            .update(cx, |editor, cx| editor.set_read_only(true, cx));
                    }
                    Err(err) => {
                        self.launch.remote_error = Some(err);
                    }
                }
            }
        }
        cx.notify();
        true
    }

    fn clear_draft_if_unchanged(
        &mut self,
        submitted_text: &str,
        submitted_attachments: &[chasm_model::Attachment],
        cx: &mut Context<Self>,
    ) {
        let session = self.session;
        let current_text = self.draft_text(cx).trim().to_owned();
        let current_attachments = self
            .actions
            .read(cx)
            .draft(session)
            .map(|d| d.attachments().to_vec())
            .unwrap_or_default();
        self.launch.destination = None;
        if current_text != submitted_text || current_attachments.as_slice() != submitted_attachments
        {
            return;
        }
        self.editor.update(cx, |editor, cx| {
            editor.set_text("", cx);
        });
        self.actions.update(cx, |a, cx| {
            a.edited(session, "", cx);
            a.set_attachments(session, Vec::new(), cx);
            a.flush(session, cx);
        });
    }

    pub(super) fn open_location_menu(
        &mut self,
        _: &OpenLocationMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_choose_destination(cx) {
            return;
        }
        if !self.build_form(cx) {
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
            .is_some_and(|n| !n.listed && n.pull.is_none() && n.existing.is_none())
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
        match &pick {
            // What is chosen next says where.
            Pick::UseCurrentFiles(_) | Pick::FromPicker(_) | Pick::Branch(_) => {}
            Pick::Worktree(_) | Pick::CrossHost(_) => self.place_chosen(cx),
            Pick::NewWorktree | Pick::Existing(_) | Pick::Pull(_) | Pick::Named(_) => {
                self.place_chosen(cx);
                self.turn_on_form(cx);
            }
        }
        let Some(new) = &mut self.launch.new else {
            return;
        };
        match pick {
            Pick::Worktree(at) => {
                self.dismiss_worktree_form(cx);
                cx.emit(WorktreeChosen(at));
                self.focus_composer(window, cx);
            }
            Pick::CrossHost(dest) => {
                // Switching destination ALWAYS keeps the current draft session
                // (preserving draft text) and validates capabilities against
                // the chosen host before Send.
                let issues = self
                    .facts
                    .as_ref()
                    .map(|facts| validate_destination_for_host(&dest, facts, cx))
                    .unwrap_or_default();
                self.launch.destination = Some(dest);
                self.refuse_for_host(issues, Vec::new());
                // The form is for the draft's own project.
                if self.starts_worktree() {
                    self.dismiss_worktree_form(cx);
                }
                self.close_picker(window, cx);
            }
            Pick::UseCurrentFiles(server_id) => {
                let prompt = self.editor.read(cx).text().to_owned();
                let agent = self.facts.as_ref().map_or(
                    chasm_protocol::LaunchAgent {
                        harness: chasm_model::Harness::Claude,
                        profile: None,
                        model: None,
                        effort: None,
                        mode: None,
                        approvals: Some(chasm_model::ApprovalMode::Ask),
                        tier: None,
                        confirm_tier: false,
                    },
                    launch_agent,
                );
                self.close_picker(window, cx);
                cx.emit(UseCurrentFilesRequested {
                    server_id,
                    prompt,
                    agent,
                    again: None,
                });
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
        self.follow_destination(cx);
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
        let mut rows = Vec::new();
        match picker.kind {
            Kind::Location => {
                let current_host = self.effective_destination_host(cx);
                let multi_host = crate::hosts::HostRegistry::try_global(cx)
                    .is_some_and(|r| r.read(cx).is_multi_host());
                if multi_host {
                    rows.extend(cross_host_location_rows(&current_host, &query, cx));
                    return rows;
                }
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
                    let hits = (facts.worktrees.iter()).filter_map(|w| {
                        Some((fuzzy::rank(&bare, &[w.branch.as_deref()?], None)?, w))
                    });
                    let hits: Vec<_> = (fuzzy::best_first(hits.collect()).into_iter())
                        .map(|(_, w)| w)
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
                let matches =
                    (all.iter()).filter_map(|b| Some((fuzzy::rank(&bare, &[b], None)?, b)));
                let matches: Vec<_> = (fuzzy::best_first(matches.collect()).into_iter())
                    .map(|(_, b)| b)
                    .collect();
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
                    // Its machine's heading may be out of sight.
                    .children(row.host.filter(|_| selected).map(|(remote, name)| {
                        host_segment(remote, name)
                            .flex_none()
                            .ty(style::ty::CAPTION)
                    }))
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
        if self.launching() || !self.can_start_worktree(cx) {
            return;
        }
        self.place_chosen(cx);
        self.turn_on_form(cx);
        let Some(new) = &mut self.launch.new else {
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
            mode: chosen_mode(facts),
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
        let (Some(op), false) = (new.op, new.stopping || new.started.is_some()) else {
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
        if let Outcome::Started(session) = &finished.outcome {
            let row = worktree::operation(self.hub.read(cx), &self.index.lease, finished.id);
            let row = row.cloned().map(Box::new);
            if let Some(new) = &mut self.launch.new {
                new.started = Some(row);
            }
            self.unlock_if_let_go(cx);
            cx.emit(WorktreeStarted(*session));
            return cx.notify();
        }
        self.set_launch_op(None, cx);
        match &finished.outcome {
            Outcome::Started(_) => {}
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
        let new = self.launch.new.as_ref().filter(|new| !new.listed)?;
        let facts = self.facts.as_ref()?;
        let project = facts.project_name.clone().unwrap_or_default();
        let multi_host =
            crate::hosts::HostRegistry::try_global(cx).is_some_and(|r| r.read(cx).is_multi_host());
        let host_prefix = (multi_host || self.is_remote(cx)).then(|| {
            let host = self.host_id(cx);
            crate::hosts::HostRegistry::try_global(cx)
                .map(|r| r.read(cx).host_display_name(&host).to_owned())
                .unwrap_or_else(|| "remote".to_owned())
        });
        let can_act = self.hub.read(cx).state().can_act();
        let busy = new.op.is_some();
        // A narrow composer shortens the host name before the branch fields.
        let prefix = div()
            .id("launch-location")
            .min_w_0()
            .overflow_hidden()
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
            .when_some(host_prefix, |d, host| {
                d.child(host_segment(self.is_remote(cx), host))
            })
            .child(div().flex_none().child(project))
            .child(div().flex_none().text_color(style::faint()).child("›"));
        let row = match &new.started {
            Some(row) => row.as_deref(),
            None => (new.op)
                .and_then(|op| worktree::operation(self.hub.read(cx), &self.index.lease, op)),
        };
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
                    .overflow_hidden()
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
            // Room for both fields at their narrowest, the "from" and the
            // chevron; the location before them gives up the rest.
            let row = div()
                .flex_1()
                .min_w(style::r(176.))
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
        let menu = self.location_menu(cx);
        Some(
            div()
                .relative()
                .flex_1()
                // Too narrow for 400 beside the agent, the row wraps to its
                // own line and shrinks to that line's width.
                .flex_basis(style::r(400.))
                .min_w_0()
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

    /// The menu that is open over the composer's location.
    pub(super) fn location_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let new = self.launch.new.as_ref()?;
        Some(self.picker_panel(new, new.picker.as_ref()?, cx))
    }

    /// Compact status band for an active, uncertain, accepted, running, or
    /// failed remote launch initiated from this draft.
    pub(super) fn remote_launch_status_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        // Why the next try can't go says more than why the last one failed.
        let tracked = (self.last_launch(cx))
            .filter(|l| !(l.phase.failed() && self.launch.remote_error.is_some()));
        if let Some(launch) = tracked {
            let status = launch.phase.label(&launch.host_name);
            let next = if self.place_unknown(cx) {
                "Choose where to run it."
            } else {
                "Send tries again."
            };
            let detail = match &launch.phase {
                RemoteLaunchPhase::NeedsSetup { reason } => {
                    Some(format!("{} {next}", sentence(reason)))
                }
                RemoteLaunchPhase::Canceled => Some(next.to_owned()),
                RemoteLaunchPhase::Attaching => launch.sending(),
                phase => phase.detail().map(str::to_owned),
            };
            let left = launch.left.as_ref();
            let detail = match left {
                Some(left) => {
                    let name = (left.branch.as_deref()).unwrap_or(&left.worktree.path);
                    let stays = format!("Its worktree {name} is still on {}.", launch.host_name);
                    Some(detail.map_or(stays.clone(), |d| format!("{d} {stays}")))
                }
                None => detail,
            };
            let tone = launch.phase.tone();
            let mut actions = Vec::new();
            if let Some(left) = left {
                let open = OpenLeftWorktree {
                    server_id: launch.server_id.clone(),
                    worktree: left.worktree.clone(),
                };
                actions.push(
                    text_button("launch-open-left", "Open worktree", true)
                        .children(crate::dev_control::maybe_target(
                            || "composer-launch-open-left",
                        ))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(open.clone())))
                        .into_any_element(),
                );
            }
            if matches!(
                launch.phase,
                crate::remote_launch::RemoteLaunchPhase::Uncertain { .. }
            ) {
                let server_id = launch.server_id.clone();
                let request_id = launch.request_id;
                actions.push(
                    text_button("launch-reconnect-check", "Reconnect and check", true)
                        .children(crate::dev_control::maybe_target(
                            || "composer-launch-reconnect-check",
                        ))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if let Some(coord) =
                                crate::remote_launch::RemoteLaunchCoordinator::try_global(cx)
                            {
                                coord.update(cx, |c, cx| {
                                    c.reconnect_and_check(&server_id, request_id, cx);
                                });
                            }
                        }))
                        .into_any_element(),
                );
            }
            if launch.phase.is_in_flight() {
                let server_id = launch.server_id.clone();
                let request_id = launch.request_id;
                actions.push(
                    text_button("launch-cancel-remote", "Cancel", true)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if let Some(coord) =
                                crate::remote_launch::RemoteLaunchCoordinator::try_global(cx)
                            {
                                coord.update(cx, |c, cx| {
                                    c.cancel(&server_id, request_id, cx);
                                });
                            }
                        }))
                        .into_any_element(),
                );
            }
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .px(style::space::S14)
                    .py(style::space::S6)
                    .border_b_1()
                    .border_color(style::border())
                    .ty(style::ty::CAPTION)
                    .bg(style::panel2())
                    .children(crate::dev_control::maybe_target(
                        || "composer-launch-status",
                    ))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(tone)
                            .child(SharedString::from(status)),
                    )
                    .children(detail.map(|d| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(style::text2())
                            .child(SharedString::from(d))
                    }))
                    .children(actions)
                    .into_any_element(),
            );
        }
        let err = self.launch.remote_error.as_ref().cloned().or_else(|| {
            self.launch
                .destination
                .as_ref()
                .filter(|d| !d.validation.is_empty())
                .map(|d| d.validation.join(" "))
        })?;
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
                .child(div().flex_1().min_w_0().child(SharedString::from(err)))
                .into_any_element(),
        )
    }

    /// Shows the chosen cross-host destination (`build › From main`) above the
    /// prompt until Send.
    pub(super) fn cross_host_location_chip(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let dest = self.destination(cx)?;
        let menu = self.location_menu(cx);
        let busy = self.remote_launch_in_flight(cx);
        let is_remote = !dest.host.is_local();
        Some(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_end()
                .child(
                    div()
                        .id("launch-location")
                        .children(crate::dev_control::maybe_target(|| "launch-location"))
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
                                        "Choose where this new agent runs",
                                        Some(chasm_editor::by_platform!("⌥L", "Alt+L")),
                                        cx,
                                    )
                                })
                                .on_menu_click(
                                    self.picker_owner(cx),
                                    cx.listener(|this, _, window, cx| {
                                        this.open_location_menu(&OpenLocationMenu, window, cx);
                                    }),
                                )
                        })
                        .child(host_segment(is_remote, dest.host_name.clone()))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(style::text())
                                .child(SharedString::from(dest.place())),
                        )
                        .when(!busy, |d| {
                            d.child(
                                icon(Icon::ChevronDown, style::icon::I10)
                                    .flex_none()
                                    .text_color(style::faint()),
                            )
                        }),
                )
                .children(menu.map(|m| div().absolute().top_0().right_0().child(m)))
                .into_any_element(),
        )
    }

    /// Why the new worktree can't start, under the composer's head, and
    /// what to do about it.
    pub(super) fn new_worktree_error(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let new = self.launch.new.as_ref().filter(|new| !new.listed)?;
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

/// `text` with a capital and a full stop.
pub(crate) fn sentence(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let mut said: String = chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect());
    if !said.ends_with(['.', '!', '?']) {
        said.push('.');
    }
    said
}

/// The location list over every machine, each with its rows under it:
/// `current_host` first, or with a query the machine with the best match,
/// and its best row first.
fn cross_host_location_rows(
    current_host: &crate::hosts::HostId,
    query: &str,
    cx: &App,
) -> Vec<PickRow> {
    let Some(reg_entity) = crate::hosts::HostRegistry::try_global(cx) else {
        return Vec::new();
    };
    let reg = reg_entity.read(cx);
    let mut hosts = reg.handles();
    hosts.sort_by_key(|h| {
        if h.id() == current_host {
            0usize
        } else if h.id().is_local() {
            1
        } else {
            2
        }
    });
    let mut found: Vec<(Rank, (usize, PickRow))> = Vec::new();
    let mut headings = Vec::new();
    for (at, handle) in hosts.into_iter().enumerate() {
        let host_id = handle.id().clone();
        let host_name = reg.host_display_name(&host_id).to_owned();
        let entry = reg.entry(&host_id);
        let status = entry
            .map(|e| e.status(cx))
            .unwrap_or(crate::hosts::HostStatus::Unavailable);
        let is_remote = !host_id.is_local();
        let index_rows = handle.hub().read(cx).index();
        let mut add = |names: &[&str], path: Option<&str>, row: PickRow| {
            found.extend(fuzzy::rank(query, names, path).map(|rank| (rank, (at, row))));
        };
        if is_remote && !status.is_ready() {
            let reason = match status {
                crate::hosts::HostStatus::ExplicitlyDisconnected => "Disconnected",
                crate::hosts::HostStatus::IdentityMismatch(_) => "Identity mismatch",
                crate::hosts::HostStatus::InUse => "In use elsewhere",
                crate::hosts::HostStatus::Incompatible(_) => "Incompatible version",
                crate::hosts::HostStatus::Connecting | crate::hosts::HostStatus::Synchronizing => {
                    "Connecting…"
                }
                _ => "Offline",
            };
            let row = PickRow {
                icon: Some(Icon::Branch),
                ..PickRow::note(host_name.clone()).detail(reason)
            };
            add(&[&host_name], None, row);
        } else {
            if is_remote
                && current_host.is_local()
                && let crate::hosts::HostId::Remote(server_id) = &host_id
            {
                add(
                    &[&host_name, "use current files copy"],
                    None,
                    PickRow::new(
                        Pick::UseCurrentFiles(server_id.clone()),
                        Icon::Branch,
                        "Use current files",
                    )
                    .detail("optional file copy")
                    .on(is_remote, &host_name),
                );
            }
            if let Some(index) = index_rows {
                let mut projects: Vec<&chasm_protocol::ProjectRow> = index
                    .values()
                    .filter_map(|r| match r {
                        chasm_protocol::Row::Project(p) => Some(p),
                        _ => None,
                    })
                    .collect();
                projects.sort_by(|a, b| a.name.cmp(&b.name));
                for proj in projects {
                    let mut wts: Vec<&chasm_protocol::WorktreeRow> = index
                        .values()
                        .filter_map(|r| match r {
                            chasm_protocol::Row::Worktree(w) if w.project == proj.id => Some(w),
                            _ => None,
                        })
                        .collect();
                    wts.sort_by(|a, b| {
                        (!a.main)
                            .cmp(&(!b.main))
                            .then_with(|| a.branch.cmp(&b.branch))
                    });
                    let main_branch = wts.iter().find(|w| w.main).and_then(|w| w.branch.clone());
                    if proj.kind == chasm_protocol::ProjectKind::Git {
                        let label = match &main_branch {
                            Some(b) => format!("From {b}"),
                            None => "New worktree".to_owned(),
                        };
                        let dest = CrossHostDestination {
                            host: host_id.clone(),
                            host_name: host_name.clone(),
                            project: proj.id.clone(),
                            project_name: proj.name.clone(),
                            target: CrossHostTarget::NewWorktree {
                                start: None,
                                base: main_branch.clone(),
                                name: None,
                            },
                            validation: Vec::new(),
                        };
                        let detail = format!("{} · new worktree", proj.name);
                        add(
                            &[&host_name, &proj.name, &label, "new worktree"],
                            None,
                            PickRow::new(Pick::CrossHost(dest), Icon::Plus, label.clone())
                                .detail(detail)
                                .on(is_remote, &host_name),
                        );
                    }
                    for wt in wts {
                        let branch = wt.branch.clone();
                        let label = branch.clone().unwrap_or_else(|| "detached".to_owned());
                        let dest = CrossHostDestination {
                            host: host_id.clone(),
                            host_name: host_name.clone(),
                            project: proj.id.clone(),
                            project_name: proj.name.clone(),
                            target: CrossHostTarget::Existing {
                                path: wt.path.clone(),
                                branch: branch.clone(),
                            },
                            validation: Vec::new(),
                        };
                        let detail = if wt.main {
                            format!("{} · main checkout", proj.name)
                        } else {
                            proj.name.clone()
                        };
                        add(
                            &[&host_name, &proj.name, &label],
                            Some(&wt.path),
                            PickRow::new(Pick::CrossHost(dest), Icon::Branch, label.clone())
                                .mono()
                                .detail(detail)
                                .on(is_remote, &host_name),
                        );
                    }
                }
            }
        }
        let glyph = match is_remote {
            true => Icon::Server,
            false => Icon::Laptop,
        };
        headings.push(PickRow {
            icon: Some(glyph),
            ..PickRow::note(host_name)
        });
    }
    // The machines in the order of their best rows, then each one's rows.
    let mut groups: Vec<(usize, Vec<PickRow>)> = Vec::new();
    for (_, (at, row)) in fuzzy::best_first(found) {
        match groups.iter_mut().find(|(of, _)| *of == at) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((at, vec![headings[at].clone(), row])),
        }
    }
    let mut rows: Vec<PickRow> = groups.into_iter().flat_map(|(_, rows)| rows).collect();
    if rows.is_empty() {
        rows.push(PickRow::note("No matching destination"));
    }
    rows
}

/// A host's icon and name, then the separator before what follows on it,
/// at the start of a composer's location.
pub(super) fn host_segment(remote: bool, name: String) -> gpui::Div {
    div()
        .min_w(style::r(48.))
        .flex()
        .items_center()
        .gap(style::space::S6)
        .child(
            icon(
                if remote { Icon::Server } else { Icon::Laptop },
                style::icon::I12,
            )
            .flex_none()
            .text_color(style::muted()),
        )
        .child(
            div()
                .min_w_0()
                .max_w(style::r(160.))
                .truncate()
                .text_color(style::text())
                .child(SharedString::from(name)),
        )
        .child(div().flex_none().text_color(style::faint()).child("›"))
}

/// Validates harness, model, effort, permissions and host status
/// against the chosen destination host's reported capabilities.
pub(super) fn validate_destination_for_host(
    dest: &CrossHostDestination,
    facts: &super::facts::Facts,
    cx: &App,
) -> Vec<String> {
    let mut issues = Vec::new();
    let Some(reg_entity) = crate::hosts::HostRegistry::try_global(cx) else {
        return vec!["Host registry is unavailable.".to_owned()];
    };
    let reg = reg_entity.read(cx);
    let Some(entry) = reg.entry(&dest.host) else {
        return vec![format!("{} is no longer registered.", dest.host_name)];
    };
    match entry.status(cx) {
        crate::hosts::HostStatus::Ready => {}
        crate::hosts::HostStatus::ExplicitlyDisconnected => {
            issues.push(format!(
                "{} is disconnected. Reconnect first.",
                dest.host_name
            ));
            return issues;
        }
        crate::hosts::HostStatus::IdentityMismatch(_) => {
            issues.push(format!(
                "{} identity changed. Re-pair in Settings → Servers.",
                dest.host_name
            ));
            return issues;
        }
        crate::hosts::HostStatus::InUse => {
            issues.push(crate::hosts::in_use_text(&dest.host_name));
            return issues;
        }
        _ => {
            issues.push(format!("{} is offline right now.", dest.host_name));
            return issues;
        }
    }
    let Some(index) = entry.handle().hub().read(cx).index() else {
        issues.push(format!(
            "Still loading capabilities from {}.",
            dest.host_name
        ));
        return issues;
    };
    let project_row = index.values().find_map(|r| match r {
        chasm_protocol::Row::Project(p) if p.id == dest.project => Some(p),
        _ => None,
    });
    let Some(project_row) = project_row else {
        issues.push(format!(
            "Project {} is not available on {}.",
            dest.project_name, dest.host_name
        ));
        return issues;
    };
    let harnesses: Vec<chasm_protocol::HarnessRow> = index
        .values()
        .find_map(|r| match r {
            chasm_protocol::Row::Daemon(d) => Some(
                d.profiles
                    .iter()
                    .find(|p| Some(p.id.as_str()) == project_row.profile.as_deref())
                    .map_or_else(|| d.harnesses.clone(), |p| p.harnesses.clone()),
            ),
            _ => None,
        })
        .unwrap_or_default();
    if harnesses.is_empty() {
        issues.push(format!(
            "Still loading harness availability from {}.",
            dest.host_name
        ));
        return issues;
    }
    let harness = facts.harness;
    let avail = harnesses
        .iter()
        .find(|h| h.harness == harness)
        .map(|h| &h.availability);
    match avail {
        Some(chasm_protocol::Availability::Ready {}) => {}
        Some(_) => {
            issues.push(format!(
                "Sign in to {} on {}, then retry.",
                harness.display_name(),
                dest.host_name
            ));
        }
        None => {
            issues.push(format!(
                "{} is not available on {}.",
                harness.display_name(),
                dest.host_name
            ));
        }
    }
    if let Some(model) = &facts.model
        && let Err(why) = harness.check_model(model)
    {
        issues.push(format!(
            "Model {model} isn't available for {} on {}: {why}",
            harness.display_name(),
            dest.host_name
        ));
    }
    if let Some(effort) = &facts.effort
        && let Err(why) = harness.check_effort(effort)
    {
        issues.push(format!(
            "Effort {effort} isn't available for {} on {}: {why}",
            harness.display_name(),
            dest.host_name
        ));
    }
    if harness == chasm_model::Harness::OpenCode
        && matches!(facts.approvals, chasm_model::ApprovalMode::Ask)
    {
        issues.push(format!(
            "OpenCode on {} does not support per-action approval prompts. Change permissions before sending.",
            dest.host_name
        ));
    }
    issues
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
                disk_full: false,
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
    fn a_machines_name_puts_its_rows_first(cx: &mut gpui::TestAppContext) {
        let (chat, _, _, cx) = beside_a_server(cx);
        chat.update_in(cx, |chat, window, cx| {
            blank(chat, cx);
            chat.open_picker(Kind::Location, window, cx);
            let filter = chat.launch.new.as_ref().unwrap().filter.clone();
            let mut found = |query: &str| -> Vec<(String, bool)> {
                filter.update(cx, |f, cx| f.set_text(query, cx));
                (chat.picker_rows(cx).into_iter())
                    .filter(|r| r.pick.is_some())
                    .map(|r| (r.label, r.host.unwrap().0))
                    .collect()
            };
            let files = ("Use current files".to_owned(), true);
            let new = |remote| ("New worktree".to_owned(), remote);
            assert_eq!(found(""), [new(false), files.clone(), new(true)]);
            assert_eq!(found("build"), [files.clone(), new(true)]);
            assert_eq!(found("bui led"), [new(true)]);
            assert_eq!(found("ledger"), [new(false), new(true)]);
            assert_eq!(found("current build"), [files]);
            assert!(found("build nowhere").is_empty());
        });
    }

    /// Picking a place in the list ends the draft's own form, which is for
    /// its own project.
    #[gpui::test]
    fn a_place_picked_in_the_list_replaces_the_form(cx: &mut gpui::TestAppContext) {
        let (chat, _, _, cx) = beside_a_server(cx);
        chat.update_in(cx, |chat, window, cx| {
            blank(chat, cx);
            assert!(chat.starts_worktree());
            let dest = on_build(CrossHostTarget::Existing {
                path: "/srv/ledger".into(),
                branch: Some("main".into()),
            });
            chat.launch_pick(Pick::CrossHost(dest), window, cx);
            assert!(!chat.starts_worktree());
            let dest = chat.destination(cx).unwrap();
            assert_eq!(dest.project, ProjectId("p-remote".into()));
        });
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

    #[gpui::test]
    fn destination_picker_is_only_available_on_unsent_blank_drafts(cx: &mut gpui::TestAppContext) {
        use crate::chat::tests::{asked, facts, live, serve_live};
        let (chat, cx) = asked(cx, live(1, ""));
        chat.update(cx, |chat, cx| {
            let mut f = facts(chasm_model::Harness::Claude, "/repo".into());
            f.blank = true;
            f.project = Some(ProjectId("p".into()));
            f.place = Some(Place::Main);
            chat.facts = Some(f);
            assert!(chat.can_choose_destination(cx));
        });

        // Active turn -> host is fixed.
        let mut working = live(1, "");
        working.state.run = chasm_model::RunState::Running {
            run: chasm_model::RunSeq(1),
        };
        serve_live(cx, vec![(1, working)], 1);
        chat.update(cx, |chat, cx| {
            assert!(!chat.can_choose_destination(cx));
        });

        // Completed turn (blank == false) -> host is fixed.
        serve_live(cx, vec![(1, live(1, ""))], 1);
        chat.update(cx, |chat, cx| {
            if let Some(f) = &mut chat.facts {
                f.blank = false;
            }
            assert!(!chat.can_choose_destination(cx));
        });

        // Pending approval -> host is fixed even if blank flag were still true.
        let mut approval = live(1, "");
        approval.state.open_requests.push(chasm_model::OpenRequest {
            id: chasm_model::RequestId {
                run: chasm_model::RunSeq(1),
                provider: "req-1".into(),
            },
            req: chasm_model::Request::Unsupported {
                subtype: "approval".into(),
                raw: chasm_model::RawJson(
                    serde_json::value::RawValue::from_string("null".into()).unwrap(),
                ),
            },
            opened_ms: 0,
        });
        serve_live(cx, vec![(1, approval)], 1);
        chat.update(cx, |chat, cx| {
            if let Some(f) = &mut chat.facts {
                f.blank = true;
            }
            assert!(!chat.can_choose_destination(cx));
        });
    }

    #[gpui::test]
    fn switching_destination_preserves_draft_and_validates_capabilities(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::hosts::{HostId, HostRegistry, ServerId, ServerRecord};
        let reg = cx.update(HostRegistry::init_offline);
        let srv_id = ServerId::parse("srv-build").unwrap();
        let rec = ServerRecord::new(
            srv_id.clone(),
            "build",
            "build.local",
            "store-build",
            "stable",
        );
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec, cx).unwrap();
        });
        // Remote is initially offline: validation blocks send cleanly.
        let dest = CrossHostDestination {
            host: HostId::Remote(srv_id.clone()),
            host_name: "build".into(),
            project: ProjectId("p-remote".into()),
            project_name: "demo-repo".into(),
            target: CrossHostTarget::Existing {
                path: "/srv/demo-repo-docs".into(),
                branch: Some("docs/import".into()),
            },
            validation: Vec::new(),
        };
        assert_eq!(dest.summary(), "build › demo-repo / docs/import");
        let facts = super::super::facts::Facts {
            harness: chasm_model::Harness::OpenCode,
            unprompted: false,
            env_hint_hidden: false,
            approvals: chasm_model::ApprovalMode::Ask,
            run_approvals: None,
            model: None,
            mode: None,
            effort: None,
            defaults: Default::default(),
            blank: true,
            side_chat_of: None,
            harnesses: Vec::new(),
            other_account: None,
            last_harness: None,
            project: Some(ProjectId("p-local".into())),
            project_name: Some("demo-repo".into()),
            worktree: None,
            place: Some(Place::Main),
            cwd: "/local/demo-repo".into(),
            worktrees: Vec::new(),
            setup: None,
            disk_full: false,
            limit: None,
        };
        let issues = cx.update(|cx| validate_destination_for_host(&dest, &facts, cx));
        assert!(issues.iter().any(|m| m.contains("offline")), "{issues:?}");

        // Branch choice is preserved verbatim (never silently changed to main).
        match &dest.target {
            CrossHostTarget::Existing { branch, .. } => {
                assert_eq!(branch.as_deref(), Some("docs/import"));
            }
            other => panic!("unexpected target: {other:?}"),
        }
    }

    #[gpui::test]
    fn switching_remote_draft_to_local_delivers_prompt_and_preserves_on_failure(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::hosts::{HostId, HostRegistry, ServerId, ServerRecord};
        use chasm_protocol::{ActResult, Created, Rejection, SendMode};

        let remote_session: SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T701".parse().unwrap();
        let local_session: SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T702".parse().unwrap();
        let local_wt_session: SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T703".parse().unwrap();

        let (reg, local_hub, lease) = cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_editor::init(cx);
            let reg = HostRegistry::init_offline(cx);
            let srv_id = ServerId::parse("srv-draft").unwrap();
            let rec = ServerRecord::new(srv_id, "build", "dev@build", "store-b", "stable");
            reg.update(cx, |r, cx| {
                r.attach_remote_offline(rec, cx).unwrap();
            });
            let local_hub = reg.read(cx).local().hub().clone();
            let lease =
                local_hub.update(cx, |h, cx| h.acquire(chasm_protocol::Topic::Index {}, cx));
            let handle = local_hub
                .read(cx)
                .handle(&chasm_protocol::Topic::Index {})
                .unwrap();
            let daemon_row = chasm_protocol::Row::Daemon(chasm_protocol::DaemonRow {
                phase: chasm_protocol::DaemonPhase::Ready {},
                harnesses: vec![chasm_protocol::HarnessRow {
                    harness: chasm_model::Harness::Claude,
                    availability: chasm_protocol::Availability::Ready {},
                    sign_in: String::new(),
                }],
                usage: Vec::new(),
                plugin_problem: None,
                disk_full: false,
                profiles: Vec::new(),
            });
            let project_row = chasm_protocol::Row::Project(chasm_protocol::ProjectRow {
                former: Vec::new(),
                env_hint_hidden: false,
                id: ProjectId("p-local".into()),
                kind: chasm_protocol::ProjectKind::Git,
                name: "ledger".into(),
                renamed: None,
                root: "/local/ledger".into(),
                common_git_dir: Some("/local/ledger/.git".into()),
                last_harness: None,
                profile: None,
                icon: None,
                images: Vec::new(),
                github: None,
                worktrees_unread: false,
                images_unread: false,
                muted: false,
            });
            local_hub.update(cx, |h, cx| {
                h.apply_events(
                    vec![
                        chasm_client::Event::State(chasm_client::ConnState::Connecting),
                        chasm_client::Event::State(chasm_client::ConnState::Negotiating),
                        crate::sync::state::tests::welcome(chasm_protocol::DaemonPhase::Ready {}),
                        chasm_client::Event::State(chasm_client::ConnState::Synchronizing),
                        chasm_client::Event::Resubscribed {
                            handle,
                            sub: chasm_protocol::SubId(1),
                        },
                        chasm_client::Event::Topic {
                            handle,
                            msg: chasm_protocol::ServerMsg::Snapshot {
                                sub: chasm_protocol::SubId(1),
                                seq: 0,
                                body: chasm_protocol::TopicSnapshot::Index {
                                    rows: vec![daemon_row, project_row],
                                },
                            },
                        },
                        chasm_client::Event::State(chasm_client::ConnState::Ready),
                        chasm_client::Event::DaemonReady,
                    ],
                    cx,
                );
            });
            (reg, local_hub, lease)
        });
        let _keep_lease = lease;

        let srv_id = ServerId::parse("srv-draft").unwrap();
        let remote_handle = reg.read_with(cx, |r, _| {
            r.entry(&HostId::Remote(srv_id)).unwrap().handle()
        });
        let (chat, cx) = cx.add_window_view(|window, cx| {
            ChatView::new_for_host(
                remote_handle,
                remote_session,
                crate::chat::Mode::Active,
                window,
                cx,
            )
        });
        let switched = std::rc::Rc::new(std::cell::RefCell::new(Vec::<LocalDraftSwitched>::new()));
        let switched_c = switched.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&chat, move |_, ev: &LocalDraftSwitched, _| {
                switched_c.borrow_mut().push(ev.clone());
            })
        });

        let base_facts = || super::super::facts::Facts {
            harness: chasm_model::Harness::Claude,
            unprompted: false,
            env_hint_hidden: false,
            approvals: chasm_model::ApprovalMode::Ask,
            run_approvals: None,
            model: None,
            mode: None,
            effort: None,
            defaults: Default::default(),
            blank: true,
            side_chat_of: None,
            harnesses: Vec::new(),
            other_account: None,
            last_harness: None,
            project: Some(ProjectId("p-remote".into())),
            project_name: Some("ledger".into()),
            worktree: None,
            place: Some(Place::Main),
            cwd: "/srv/ledger".into(),
            worktrees: Vec::new(),
            setup: None,
            disk_full: false,
            limit: None,
        };
        let existing_dest = || CrossHostDestination {
            host: HostId::Local,
            host_name: "This Mac".into(),
            project: ProjectId("p-local".into()),
            project_name: "ledger".into(),
            target: CrossHostTarget::Existing {
                path: "/local/ledger".into(),
                branch: Some("main".into()),
            },
            validation: Vec::new(),
        };

        let ack = |action_id, result, cx: &mut gpui::VisualTestContext| {
            local_hub.update(cx, |h, cx| {
                h.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx);
            });
        };

        // A draft staying in its own checkout on the server is an ordinary send.
        chat.update(cx, |c, cx| {
            c.facts = Some(base_facts());
            assert!(c.can_choose_destination(cx));
            assert!(!c.should_submit_destination(cx));
        });

        // 1. Remote attachments block cross-host switch to This Mac before dispatch.
        let img = chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: None,
            layout: None,
            callouts: None,
        };
        chat.update(cx, |c, cx| {
            c.facts = Some(base_facts());
            c.launch.destination = Some(existing_dest());
            c.actions
                .update(cx, |a, cx| a.set_attachments(remote_session, vec![img], cx));
            assert!(c.submit_destination(cx));
            assert!(
                c.launch
                    .remote_error
                    .as_deref()
                    .unwrap()
                    .contains("Remove remote attachments")
            );
            c.actions.update(cx, |a, cx| {
                a.set_attachments(remote_session, Vec::new(), cx)
            });
        });
        // It goes with them.
        chat.read_with(cx, |c, _| assert_eq!(c.launch.remote_error, None));
        assert!(cx.update(|_, cx| local_hub.read(cx).acted().is_empty()));

        // 2. Existing target failure preserves the typed draft and surfaces error.
        chat.update(cx, |c, cx| {
            c.facts = Some(base_facts());
            c.launch.destination = Some(existing_dest());
            c.editor
                .update(cx, |e, cx| e.set_text("Keep this prompt", cx));
            c.actions
                .update(cx, |a, cx| a.edited(remote_session, "Keep this prompt", cx));
            assert!(c.submit_destination(cx));
            assert_eq!(c.launch.remote_error, None);
        });
        let fail_id = cx.update(|_, cx| local_hub.read(cx).acted().last().unwrap().0);
        ack(
            fail_id,
            ActResult::Rejected {
                reason: Rejection::Internal {
                    message: "boom".into(),
                },
            },
            cx,
        );
        cx.run_until_parked();
        chat.read_with(cx, |c, cx| {
            assert_eq!(c.draft_text(cx), "Keep this prompt");
            assert!(c.launch.remote_error.as_deref().unwrap().contains("boom"));
            assert!(!c.launch.pending_local_switch);
        });
        assert!(switched.borrow().is_empty());

        // 3. Existing target success sends the typed prompt; edits made while
        //    awaiting ack are preserved instead of overwritten. The agent
        //    starts with what was chosen for the draft.
        let chosen = || super::super::facts::Facts {
            model: Some("opus".into()),
            effort: Some("high".into()),
            mode: Some(chasm_model::AgentMode::Plan),
            ..base_facts()
        };
        chat.update(cx, |c, cx| {
            c.facts = Some(chosen());
            assert!(c.submit_destination(cx));
            assert_eq!(c.launch.remote_error, None);
        });
        let (new_id, new_action) =
            cx.update(|_, cx| local_hub.read(cx).acted().last().unwrap().clone());
        match new_action {
            Action::NewSession {
                model,
                effort,
                mode,
                ..
            } => {
                assert_eq!(model.as_deref(), Some("opus"));
                assert_eq!(effort.as_deref(), Some("high"));
                assert_eq!(mode, Some(chasm_model::AgentMode::Plan));
            }
            other => panic!("expected NewSession, got {other:?}"),
        }
        chat.update(cx, |c, cx| {
            c.editor.update(cx, |e, cx| e.set_text("Follow-up B", cx));
            c.actions
                .update(cx, |a, cx| a.edited(remote_session, "Follow-up B", cx));
        });
        ack(
            new_id,
            ActResult::Done {
                created: Some(Created::Session {
                    session: local_session,
                }),
                draft_rev: None,
            },
            cx,
        );
        cx.run_until_parked();
        let (send_id, send_action) =
            cx.update(|_, cx| local_hub.read(cx).acted().last().unwrap().clone());
        match send_action {
            Action::Send {
                session,
                text,
                mode,
                ..
            } => {
                assert_eq!(session, local_session);
                assert_eq!(text, "Keep this prompt");
                assert_eq!(mode, SendMode::Queue);
            }
            other => panic!("expected Action::Send, got {other:?}"),
        }
        ack(
            send_id,
            ActResult::Done {
                created: None,
                draft_rev: None,
            },
            cx,
        );
        cx.run_until_parked();
        assert_eq!(
            switched.borrow().as_slice(),
            &[LocalDraftSwitched::Session(local_session)]
        );
        chat.read_with(cx, |c, cx| {
            assert_eq!(c.draft_text(cx), "Follow-up B");
            assert!(c.launch.remote_error.is_none());
        });

        // 4. NewWorktree target success focuses the created session, delivers prompt,
        //    and clears the unchanged draft.
        switched.borrow_mut().clear();
        chat.update(cx, |c, cx| {
            c.facts = Some(chosen());
            c.launch.destination = Some(CrossHostDestination {
                host: HostId::Local,
                host_name: "This Mac".into(),
                project: ProjectId("p-local".into()),
                project_name: "ledger".into(),
                target: CrossHostTarget::NewWorktree {
                    start: None,
                    base: Some("main".into()),
                    name: Some("feat-local".into()),
                },
                validation: Vec::new(),
            });
            c.editor
                .update(cx, |e, cx| e.set_text("Build local wt", cx));
            c.actions
                .update(cx, |a, cx| a.edited(remote_session, "Build local wt", cx));
            assert!(c.submit_destination(cx));
            assert_eq!(c.launch.remote_error, None);
        });
        let (wt_id, wt_action) =
            cx.update(|_, cx| local_hub.read(cx).acted().last().unwrap().clone());
        match wt_action {
            Action::CreateWorktree {
                prompt,
                model,
                effort,
                mode,
                ..
            } => {
                assert_eq!(prompt.as_deref(), Some("Build local wt"));
                assert_eq!(model.as_deref(), Some("opus"));
                assert_eq!(effort.as_deref(), Some("high"));
                assert_eq!(mode, Some(chasm_model::AgentMode::Plan));
            }
            other => panic!("expected CreateWorktree, got {other:?}"),
        }
        ack(
            wt_id,
            ActResult::Done {
                created: Some(Created::Worktree {
                    path: "/local/wt-feat".into(),
                    session: Some(local_wt_session),
                    existing: false,
                }),
                draft_rev: None,
            },
            cx,
        );
        cx.run_until_parked();
        assert_eq!(
            switched.borrow().as_slice(),
            &[LocalDraftSwitched::Session(local_wt_session)]
        );
        chat.read_with(cx, |c, cx| {
            assert_eq!(c.draft_text(cx), "");
        });
    }

    #[test]
    fn plan_submission_enforces_attachment_origin_and_routes_combinations() {
        use crate::hosts::{HostId, ServerId};

        let srv_a = ServerId::parse("srv-a").unwrap();
        let srv_b = ServerId::parse("srv-b").unwrap();
        let remote_a = HostId::Remote(srv_a.clone());
        let remote_b = HostId::Remote(srv_b);
        let proj = ProjectId("p".into());
        let image = chasm_model::Attachment::Image {
            blob: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .parse()
                .unwrap(),
            media_type: "image/png".into(),
            bytes: 42,
            width: 1,
            height: 1,
            name: None,
            layout: None,
            callouts: None,
        };
        let video = chasm_model::Attachment::Video {
            path: "/tmp/demo.mp4".into(),
            bytes: 100,
            duration_ms: Some(1000),
            poster: None,
            origin: None,
        };

        let dest = |host: HostId, target: CrossHostTarget| CrossHostDestination {
            host,
            host_name: "host".into(),
            project: proj.clone(),
            project_name: "proj".into(),
            target,
            validation: Vec::new(),
        };
        let existing = CrossHostTarget::Existing {
            path: "/repo".into(),
            branch: Some("main".into()),
        };
        let new_wt = CrossHostTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: Some("feat".into()),
        };

        // This machine's files are copied to a server; a server's stay there.
        assert!(
            validate_attachment_origin(&HostId::Local, &remote_a, std::slice::from_ref(&image))
                .is_ok()
        );
        assert!(
            validate_attachment_origin(&remote_a, &HostId::Local, std::slice::from_ref(&image))
                .is_err()
        );
        assert!(
            validate_attachment_origin(&remote_a, &remote_b, std::slice::from_ref(&image)).is_err()
        );
        // A video goes where its host's own copy of it is.
        assert!(
            validate_attachment_origin(&remote_a, &remote_b, std::slice::from_ref(&video)).is_err()
        );
        assert!(
            validate_attachment_origin(&remote_a, &remote_a, std::slice::from_ref(&video)).is_ok()
        );
        assert!(
            validate_attachment_origin(
                &HostId::Local,
                &HostId::Local,
                std::slice::from_ref(&video)
            )
            .is_ok()
        );
        // Same-host image allowed on both local and remote.
        assert!(
            validate_attachment_origin(&remote_a, &remote_a, std::slice::from_ref(&image)).is_ok()
        );
        assert!(
            validate_attachment_origin(
                &HostId::Local,
                &HostId::Local,
                std::slice::from_ref(&image)
            )
            .is_ok()
        );

        // Table of plan_submission routing combinations.
        let plan_same_local = plan_submission(SubmissionInput {
            source_host: &HostId::Local,
            dest: &dest(HostId::Local, existing.clone()),
            source_worktree_path: Some("/repo"),
            prompt: "hi",
            attachments: std::slice::from_ref(&image),
            capability_issues: &[],
        })
        .unwrap();
        assert_eq!(plan_same_local, SubmissionPlan::SameWorktree);

        let same_remote = |path| {
            plan_submission(SubmissionInput {
                source_host: &remote_a,
                dest: &dest(remote_a.clone(), existing.clone()),
                source_worktree_path: Some(path),
                prompt: "hi",
                attachments: std::slice::from_ref(&image),
                capability_issues: &[],
            })
            .unwrap()
        };
        assert_eq!(same_remote("/repo"), SubmissionPlan::SameWorktree);
        assert!(matches!(
            same_remote("/repo-other"),
            SubmissionPlan::RemoteLaunch { .. }
        ));

        let plan_local_new_wt = plan_submission(SubmissionInput {
            source_host: &HostId::Local,
            dest: &dest(HostId::Local, new_wt.clone()),
            source_worktree_path: Some("/repo"),
            prompt: "  build it  ",
            attachments: std::slice::from_ref(&image),
            capability_issues: &[],
        })
        .unwrap();
        assert!(matches!(
            plan_local_new_wt,
            SubmissionPlan::LocalNewWorktreeHere { prompt, attachments, .. }
                if prompt == "build it" && attachments.len() == 1
        ));

        let plan_remote_to_local_wt = plan_submission(SubmissionInput {
            source_host: &remote_a,
            dest: &dest(HostId::Local, new_wt.clone()),
            source_worktree_path: Some("/srv/repo"),
            prompt: "switch local",
            attachments: &[],
            capability_issues: &[],
        })
        .unwrap();
        assert!(matches!(
            plan_remote_to_local_wt,
            SubmissionPlan::LocalNewWorktreeSwitch { prompt, .. } if prompt == "switch local"
        ));

        let plan_remote_to_local_existing = plan_submission(SubmissionInput {
            source_host: &remote_a,
            dest: &dest(HostId::Local, existing.clone()),
            source_worktree_path: Some("/srv/repo"),
            prompt: "switch existing",
            attachments: &[],
            capability_issues: &[],
        })
        .unwrap();
        assert!(matches!(
            plan_remote_to_local_existing,
            SubmissionPlan::LocalExistingSwitch { path, attachments, .. }
                if path == "/repo" && attachments.is_empty()
        ));

        let plan_local_to_remote = plan_submission(SubmissionInput {
            source_host: &HostId::Local,
            dest: &dest(remote_a.clone(), new_wt),
            source_worktree_path: Some("/repo"),
            prompt: "ship remote",
            attachments: &[],
            capability_issues: &[],
        })
        .unwrap();
        assert!(matches!(
            plan_local_to_remote,
            SubmissionPlan::RemoteLaunch { server_id, attachments, .. }
                if server_id == srv_a && attachments.is_empty()
        ));

        // Empty prompt + no attachments rejected.
        let errs = plan_submission(SubmissionInput {
            source_host: &HostId::Local,
            dest: &dest(remote_a.clone(), existing.clone()),
            source_worktree_path: Some("/repo"),
            prompt: "   ",
            attachments: &[],
            capability_issues: &["offline".into()],
        })
        .unwrap_err();
        assert_eq!(errs.len(), 2);

        let with_image = plan_submission(SubmissionInput {
            source_host: &HostId::Local,
            dest: &dest(remote_a, existing),
            source_worktree_path: Some("/repo"),
            prompt: "ship",
            attachments: std::slice::from_ref(&image),
            capability_issues: &[],
        })
        .unwrap();
        assert!(matches!(
            with_image,
            SubmissionPlan::RemoteLaunch { attachments, .. } if attachments == [image]
        ));
    }

    /// A draft on this machine beside the server `build`, which has the
    /// project `p-remote`, both ready.
    fn beside_a_server(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<ChatView>,
        Entity<crate::sync::SyncHub>,
        Entity<crate::sync::SyncHub>,
        &mut gpui::VisualTestContext,
    ) {
        use crate::hosts::{HostId, HostRegistry, ServerId, ServerRecord};
        use chasm_client::{ConnState, Event};
        use chasm_protocol::{DaemonPhase, Row, ServerMsg, SubId, Topic, TopicSnapshot};
        let (local, build) = cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_editor::init(cx);
            let reg = HostRegistry::init_offline(cx);
            let id = ServerId::parse("srv-build").unwrap();
            let rec = ServerRecord::new(id.clone(), "build", "dev@build", "store-b", "stable");
            reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());
            RemoteLaunchCoordinator::init(reg.clone(), cx);
            let reg = reg.read(cx);
            let build = reg.entry(&HostId::Remote(id)).unwrap().handle();
            (reg.local(), build)
        });
        for (handle, store, project) in [(&local, "store-l", "p"), (&build, "store-b", "p-remote")]
        {
            let hub = handle.hub().clone();
            cx.update(|cx| {
                let lease = hub.update(cx, |h, cx| h.acquire(Topic::Index {}, cx));
                std::mem::forget(lease);
                let handle = hub.read(cx).handle(&Topic::Index {}).unwrap();
                let rows = vec![
                    Row::Daemon(chasm_protocol::DaemonRow {
                        phase: DaemonPhase::Ready {},
                        harnesses: vec![chasm_protocol::HarnessRow {
                            harness: Harness::Claude,
                            availability: chasm_protocol::Availability::Ready {},
                            sign_in: String::new(),
                        }],
                        usage: Vec::new(),
                        plugin_problem: None,
                        disk_full: false,
                        profiles: Vec::new(),
                    }),
                    Row::Project(chasm_protocol::ProjectRow {
                        former: Vec::new(),
                        env_hint_hidden: false,
                        id: ProjectId(project.into()),
                        kind: chasm_protocol::ProjectKind::Git,
                        name: "ledger".into(),
                        renamed: None,
                        root: "/srv/ledger".into(),
                        common_git_dir: None,
                        last_harness: None,
                        profile: None,
                        icon: None,
                        images: Vec::new(),
                        github: None,
                        worktrees_unread: false,
                        images_unread: false,
                        muted: false,
                    }),
                ];
                let events = vec![
                    Event::State(ConnState::Connecting),
                    Event::State(ConnState::Negotiating),
                    Event::Welcome {
                        instance: chasm_model::InstanceId(chasm_client::new_action_id().0),
                        build_id: chasm_build::BUILD_ID.to_owned(),
                        build_seq: chasm_build::BUILD_SEQ,
                        projection_epoch: 1,
                        phase: DaemonPhase::Ready {},
                        store_id: store.to_owned(),
                    },
                    Event::State(ConnState::Synchronizing),
                    Event::Resubscribed {
                        handle,
                        sub: SubId(1),
                    },
                    Event::Topic {
                        handle,
                        msg: ServerMsg::Snapshot {
                            sub: SubId(1),
                            seq: 0,
                            body: TopicSnapshot::Index { rows },
                        },
                    },
                    Event::State(ConnState::Ready),
                    Event::DaemonReady,
                ];
                hub.update(cx, |h, cx| h.apply_events(events, cx));
            });
        }
        let session = "01JEB6Q8Z3M4N5P6Q7R8S9T711".parse().unwrap();
        let handle = local.clone();
        let (chat, cx) = cx.add_window_view(|window, cx| {
            ChatView::new_for_host(handle, session, Mode::Active, window, cx)
        });
        (chat, local.hub().clone(), build.hub().clone(), cx)
    }

    /// Sends the draft `prompt` of a blank session in the worktree `/w`.
    fn send_blank(chat: &Entity<ChatView>, prompt: &str, cx: &mut gpui::VisualTestContext) {
        chat.update(cx, |chat, cx| {
            let mut facts = crate::chat::tests::facts(Harness::Claude, "/w".into());
            facts.blank = true;
            facts.project = Some(ProjectId("p".into()));
            facts.place = Some(Place::Worktree);
            chat.facts = Some(facts);
            let session = chat.session;
            chat.actions
                .update(cx, |a, cx| a.edited(session, prompt, cx));
            chat.send(SendMode::Queue, cx);
        });
        cx.run_until_parked();
    }

    fn launches_on(
        hub: &Entity<crate::sync::SyncHub>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<(ActionId, chasm_protocol::RemoteLaunch)> {
        hub.read_with(cx, |h, _| {
            (h.acted().iter())
                .filter_map(|(id, a)| match a {
                    Action::LaunchRemote { launch } => Some((*id, (**launch).clone())),
                    _ => None,
                })
                .collect()
        })
    }

    fn answer_launch(
        hub: &Entity<crate::sync::SyncHub>,
        (action_id, launch): &(ActionId, chasm_protocol::RemoteLaunch),
        status: chasm_protocol::LaunchStatus,
        cx: &mut gpui::VisualTestContext,
    ) {
        let result = chasm_protocol::ActResult::Done {
            created: Some(chasm_protocol::Created::Launch {
                request_id: launch.request_id,
                status: Box::new(status),
            }),
            draft_rev: None,
        };
        let event = chasm_client::Event::Ack {
            action_id: *action_id,
            result,
        };
        hub.update(cx, |h, cx| h.apply_events(vec![event], cx));
        cx.run_until_parked();
    }

    fn on_build(target: CrossHostTarget) -> CrossHostDestination {
        CrossHostDestination {
            host: crate::hosts::HostId::Remote(crate::hosts::ServerId::parse("srv-build").unwrap()),
            host_name: "build".into(),
            project: ProjectId("p-remote".into()),
            project_name: "ledger".into(),
            target,
            validation: Vec::new(),
        }
    }

    /// What the composer has against a server goes once the server is back,
    /// and what else is wrong stays.
    #[gpui::test]
    fn a_server_that_is_back_is_no_longer_called_offline(cx: &mut gpui::TestAppContext) {
        use chasm_client::{ConnState, Event};
        let (chat, _, build, cx) = beside_a_server(cx);
        let conn = |state: ConnState, cx: &mut gpui::VisualTestContext| {
            build.update(cx, |h, cx| h.apply_events(vec![Event::State(state)], cx));
            cx.run_until_parked();
        };
        let back = |cx: &mut gpui::VisualTestContext| {
            build.update(cx, |h, cx| {
                h.apply_events(vec![Event::State(ConnState::Ready), Event::DaemonReady], cx)
            });
            cx.run_until_parked();
        };
        let error = |cx: &mut gpui::VisualTestContext| {
            chat.read_with(cx, |c, _| c.launch.remote_error.clone())
        };
        let facts = chat.update(cx, |c, cx| {
            blank(c, cx);
            c.launch.destination = Some(on_build(CrossHostTarget::Existing {
                path: "/srv/ledger".into(),
                branch: Some("main".into()),
            }));
            c.facts.clone()
        });
        assert!(facts.is_some());

        conn(ConnState::Disconnected, cx);
        send_blank(&chat, "Fix it", cx);
        assert_eq!(error(cx).unwrap(), "build is offline right now.");
        back(cx);
        assert_eq!(error(cx), None);
        chat.read_with(cx, |c, _| {
            assert!(c.launch.destination.as_ref().unwrap().validation.is_empty());
        });

        chat.update(cx, |c, _| c.launch.remote_error = Some("boom".into()));
        conn(ConnState::Disconnected, cx);
        back(cx);
        assert_eq!(error(cx).as_deref(), Some("boom"));
    }

    /// Send after a launch that failed or was canceled tries that server
    /// again, and nothing runs on this machine.
    #[gpui::test]
    fn sending_after_a_failed_launch_tries_the_same_place_again(cx: &mut gpui::TestAppContext) {
        use chasm_protocol::{LaunchStatus, LaunchTarget};
        let (chat, local, build, cx) = beside_a_server(cx);
        let place = CrossHostTarget::Existing {
            path: "/srv/ledger-docs".into(),
            branch: Some("docs".into()),
        };
        chat.update(cx, |c, _| {
            c.launch.destination = Some(on_build(place.clone()))
        });
        send_blank(&chat, "Fix it", cx);
        for (n, status) in [
            LaunchStatus::Refused {
                left: None,
                reason: "setup step ./setup.sh failed".into(),
            },
            LaunchStatus::Canceled { left: None },
        ]
        .into_iter()
        .enumerate()
        {
            let sent = launches_on(&build, cx);
            assert_eq!(sent.len(), n + 1);
            // On its way, another Send is nothing.
            send_blank(&chat, "Fix it", cx);
            assert_eq!(launches_on(&build, cx).len(), n + 1);
            answer_launch(&build, &sent[n], status, cx);
            chat.update(cx, |c, cx| {
                // As in a chat opened anew.
                c.launch.destination = None;
                c.launch.active_remote_launch = None;
                assert_eq!(c.destination(cx), Some(on_build(place.clone())));
                assert_eq!(c.draft_text(cx), "Fix it");
                assert!(!c.composer_locked(cx));
            });
            send_blank(&chat, "Fix it", cx);
        }
        let sent = launches_on(&build, cx);
        assert_eq!(sent.len(), 3);
        for (_, launch) in &sent {
            assert_eq!(launch.prompt, "Fix it");
            assert_eq!(
                launch.target,
                LaunchTarget::Existing {
                    path: "/srv/ledger-docs".into()
                }
            );
        }
        let ids: std::collections::HashSet<_> = sent.iter().map(|(_, l)| l.request_id).collect();
        assert_eq!(ids.len(), 3);

        // Once one got through there is nothing to send again.
        let started = LaunchStatus::Accepted {
            session: "01JEB6Q8Z3M4N5P6Q7R8S9T712".parse().unwrap(),
            prompt: chasm_client::new_action_id(),
            worktree: WorktreeRef {
                project: ProjectId("p-remote".into()),
                path: "/srv/ledger-docs".into(),
            },
            branch: Some("docs".into()),
        };
        answer_launch(&build, &sent[2], started, cx);
        send_blank(&chat, "Fix it", cx);
        assert_eq!(launches_on(&build, cx).len(), 3);
        assert!(local.read_with(cx, |h, _| {
            !(h.acted().iter())
                .any(|(_, a)| matches!(a, Action::Send { .. } | Action::CreateWorktree { .. }))
        }));
    }

    /// A draft that goes to a server shows what it starts with there, the
    /// user can change it, and one that stays shows this machine's again.
    #[gpui::test]
    fn a_draft_for_a_server_shows_what_it_starts_with_there(cx: &mut gpui::TestAppContext) {
        use crate::sync::SyncHub;
        use chasm_model::AgentMode;
        use chasm_protocol::{FetchBody, Op, Preset, Row, ServerMsg, StartDefaults, SubId, Topic};
        use gpui::VisualTestContext;
        let (chat, local, build, cx) = beside_a_server(cx);
        let set = |v: &str| Some(Preset::Set { value: v.into() });
        let mut row = crate::chat::settings::tests::indexed("", "");
        row.id = chat.read_with(cx, |c, _| c.session);
        row.effort = None;
        row.status = chasm_protocol::SessionStatus::New {};
        row.defaults = Some(StartDefaults {
            effort: set("low"),
            ..StartDefaults::default()
        });
        let serve = |seq: u64, row: chasm_protocol::SessionSummary, cx: &mut VisualTestContext| {
            local.update(cx, |hub, cx| {
                let handle = hub.handle(&Topic::Index {}).unwrap();
                let msg = ServerMsg::Delta {
                    sub: SubId(1),
                    seq,
                    ops: vec![Op::Upsert(Box::new(Row::Session(row)))],
                };
                hub.apply_events(vec![chasm_client::Event::Topic { handle, msg }], cx);
            });
            cx.run_until_parked();
        };
        serve(1, row.clone(), cx);
        let shown = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, cx| {
                (
                    c.mode_text(cx).unwrap().label,
                    c.effort_text(cx).unwrap().label,
                )
            })
        };
        let here = ("Default mode".to_owned(), "Low effort".to_owned());
        assert_eq!(shown(cx), here);

        let asked = |hub: &Entity<SyncHub>, cx: &mut VisualTestContext| {
            hub.read_with(cx, |h, _| {
                (h.asked().iter())
                    .filter(|(_, what)| matches!(what, FetchReq::StartDefaults { .. }))
                    .cloned()
                    .collect::<Vec<_>>()
            })
        };
        let place = CrossHostTarget::Existing {
            path: "/srv/ledger-docs".into(),
            branch: Some("docs".into()),
        };
        chat.update(cx, |c, cx| {
            c.launch.destination = Some(on_build(place));
            c.follow_destination(cx);
        });
        cx.run_until_parked();
        // Not this machine's, while the server hasn't said.
        assert_eq!(shown(cx).1, "Default effort");
        let sent = asked(&build, cx);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].1,
            FetchReq::StartDefaults {
                project: ProjectId("p-remote".into()),
                cwd: Some("/srv/ledger-docs".into()),
                harness: Harness::Claude,
                model: None,
                wait: false,
            }
        );
        let starts = || FetchBody::StartDefaults {
            defaults: Box::new(StartDefaults {
                effort: set("high"),
                ..StartDefaults::default()
            }),
            mode: Some(AgentMode::Plan),
        };
        build.update(cx, |h, cx| h.answer(sent[0].0, Ok(starts()), cx));
        cx.run_until_parked();
        let there = ("Plan mode".to_owned(), "High effort".to_owned());
        assert_eq!(shown(cx), there);
        // The server lists the agent's models meanwhile.
        let sent = asked(&build, cx);
        assert_eq!(sent.len(), 2);
        assert!(matches!(
            sent[1].1,
            FetchReq::StartDefaults { wait: true, .. }
        ));
        build.update(cx, |h, cx| h.answer(sent[1].0, Ok(starts()), cx));
        cx.run_until_parked();
        assert_eq!(shown(cx), there);
        assert_eq!(asked(&build, cx).len(), 2);

        // One the user chose leads, as it does there.
        let mut chosen = row.clone();
        chosen.mode = Some(AgentMode::Default);
        serve(2, chosen, cx);
        assert_eq!(shown(cx).0, "Default mode");
        serve(3, row, cx);
        assert_eq!(shown(cx), there);

        chat.update(cx, |c, cx| {
            c.launch.destination = None;
            c.follow_destination(cx);
        });
        cx.run_until_parked();
        assert_eq!(shown(cx), here);
    }

    /// A new worktree asked for in a server's own chat is made as on this
    /// machine, with its name and steps in the composer.
    #[gpui::test]
    fn a_server_s_draft_starts_its_worktree_there_as_a_local_one(cx: &mut gpui::TestAppContext) {
        use crate::hosts::{HostId, HostRegistry, ServerId};
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};
        let (_, local, build, cx) = beside_a_server(cx);
        let id = HostId::Remote(ServerId::parse("srv-build").unwrap());
        let (chat, cx) = cx.add_window_view(|window, cx| {
            let handle = HostRegistry::global(cx).read(cx).entry(&id).unwrap();
            let session = "01JEB6Q8Z3M4N5P6Q7R8S9T715".parse().unwrap();
            ChatView::new_for_host(handle.handle(), session, Mode::Active, window, cx)
        });
        let before = local.read_with(cx, |h, _| h.acted().len());
        crate::shell::tests::serve_chats_of(&build, crate::chat::tests::live(1, ""), cx);
        build.update(cx, |h, cx| {
            let handle = h.handle(&Topic::Workspace {}).unwrap();
            let (sub, seq) = (SubId(900), 0);
            let body = TopicSnapshot::Workspace {
                sidebar_projects: Vec::new(),
                profile: None,
                ui_state: None,
                display: None,
                config: None,
                rows: Vec::new(),
            };
            let msg = ServerMsg::Snapshot { sub, seq, body };
            let events = vec![
                Event::Resubscribed { handle, sub },
                Event::Topic { handle, msg },
            ];
            h.apply_events(events, cx);
        });
        chat.update(cx, blank);
        send_blank(&chat, "Fix it", cx);
        assert!(launches_on(&build, cx).is_empty());
        assert_eq!(local.read_with(cx, |h, _| h.acted().len()), before);
        let made = build.read_with(cx, |h, _| {
            (h.acted().iter())
                .filter(|(_, a)| {
                    matches!(a, Action::CreateWorktree { name, prompt, .. }
                        if name.is_empty() && prompt.as_deref() == Some("Fix it"))
                })
                .count()
        });
        assert_eq!(made, 1);
        chat.read_with(cx, |c, cx| {
            assert!(c.launching());
            assert!(c.launch.new.as_ref().unwrap().naming);
            assert!(c.last_launch(cx).is_none());
        });
    }

    /// A draft on the server itself, whose own form is for its own project,
    /// keeps the other project a failed launch was for.
    #[gpui::test]
    fn a_failed_launch_of_another_project_isnt_the_drafts_form(cx: &mut gpui::TestAppContext) {
        use crate::hosts::{HostId, HostRegistry, ServerId};
        let (_, _, build, cx) = beside_a_server(cx);
        let server = ServerId::parse("srv-build").unwrap();
        let place = CrossHostTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: None,
        };
        let choice = LaunchChoice {
            project: ProjectId("p-remote".into()),
            project_name: "ledger".into(),
            place: place.clone(),
        };
        let cases = [
            ("01JEB6Q8Z3M4N5P6Q7R8S9T713", Some(choice)),
            // As versions kept it that didn't say where it was to run.
            ("01JEB6Q8Z3M4N5P6Q7R8S9T714", None),
        ];
        for (session, choice) in &cases {
            let origin = Some((HostId::Remote(server.clone()), session.parse().unwrap()));
            let request_id = chasm_protocol::LaunchRequestId(chasm_client::new_action_id());
            let launch = crate::remote_launch::tests::make_payload(request_id, "store-b", "stable");
            cx.update(|_, cx| {
                let coord = RemoteLaunchCoordinator::try_global(cx).unwrap();
                let (server, choice) = (server.clone(), choice.clone());
                coord.update(cx, |c, cx| {
                    c.submit(server, launch, origin, None, choice, cx).unwrap()
                });
            });
            let sent = launches_on(&build, cx).pop().unwrap();
            let canceled = chasm_protocol::LaunchStatus::Canceled { left: None };
            answer_launch(&build, &sent, canceled, cx);
        }
        for (session, choice) in cases {
            let id = HostId::Remote(server.clone());
            let (chat, cx) = cx.add_window_view(|window, cx| {
                let handle = HostRegistry::global(cx).read(cx).entry(&id).unwrap();
                let handle = handle.handle();
                ChatView::new_for_host(handle, session.parse().unwrap(), Mode::Active, window, cx)
            });
            chat.update(cx, |c, cx| {
                let mut facts = crate::chat::tests::facts(Harness::Claude, "/srv/own".into());
                facts.blank = true;
                facts.project = Some(ProjectId("p-own".into()));
                facts.place = Some(Place::Worktree);
                c.facts = Some(facts.clone());
                c.restore_worktree_form(cx);
                assert!(!c.starts_worktree());
                let place = choice.map(|_| on_build(place.clone()));
                assert_eq!(c.destination(cx), place);
                assert_eq!(c.place_unknown(cx), place.is_none());
                assert!(c.should_submit_destination(cx));
            });
        }
    }

    /// A launch goes once its files are on the server, naming them as they
    /// are there. One whose files don't get there is never heard of there.
    #[gpui::test]
    fn attachments_go_to_the_server_before_the_launch(cx: &mut gpui::TestAppContext) {
        use chasm_client::{ConnState, Event};
        let (chat, _, build, cx) = beside_a_server(cx);
        let (_home, paths) = crate::chat::tests::store(cx);
        let server = std::sync::Arc::new(crate::remote_ports::tests::FakeForwards::default());
        cx.update(|_, cx| {
            let id = crate::hosts::ServerId::parse("srv-build").unwrap();
            let reg = crate::hosts::HostRegistry::try_global(cx).unwrap();
            reg.update(cx, |r, _| r.set_forwards(&id, server.clone()));
        });
        let blob = chasm_core::attachments::store(&paths, b"picture").unwrap();
        let image = chasm_model::Attachment::Image {
            blob: blob.parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 7,
            name: None,
            layout: None,
            callouts: None,
        };
        let file = |path: &str, origin: Option<&str>| chasm_model::Attachment::File {
            path: path.into(),
            bytes: 9,
            origin: origin.map(str::to_owned),
        };
        let here = vec![image.clone(), file("/w/report.pdf", None)];
        let session = chat.read_with(cx, |c, _| c.session);
        chat.update(cx, |c, cx| {
            c.launch.destination = Some(on_build(CrossHostTarget::Existing {
                path: "/srv/ledger".into(),
                branch: Some("main".into()),
            }));
            (c.actions).update(cx, |a, cx| a.set_attachments(session, here.clone(), cx));
        });
        let draft = |cx: &mut gpui::VisualTestContext| {
            chat.read_with(cx, |c, cx| (c.draft_text(cx), c.draft_attachments(cx)))
        };
        let phase = |cx: &mut gpui::VisualTestContext| {
            chat.read_with(cx, |c, cx| c.last_launch(cx).unwrap().phase)
        };
        let kept = ("Fix it".to_owned(), here.clone());

        // The connection breaks as they go.
        *server.refuses.lock().unwrap() =
            Some(|| chasm_client::ssh::SshError::Io(std::io::ErrorKind::UnexpectedEof.into()));
        send_blank(&chat, "Fix it", cx);
        assert!(launches_on(&build, cx).is_empty());
        let RemoteLaunchPhase::NeedsSetup { reason } = phase(cx) else {
            panic!("{:?}", phase(cx));
        };
        assert_eq!(
            reason,
            "The image didn't reach build: the server can't be reached."
        );
        assert_eq!(draft(cx), kept);
        assert!(!chat.read_with(cx, |c, cx| c.composer_locked(cx)));

        // Canceled as they go, while the connection comes and goes.
        *server.refuses.lock().unwrap() = None;
        chat.update(cx, |c, cx| {
            c.send(SendMode::Queue, cx);
            assert!(c.composer_locked(cx));
            let launch = c.last_launch(cx).unwrap();
            assert_eq!(launch.phase, RemoteLaunchPhase::Attaching);
            build.update(cx, |h, cx| {
                h.apply_events(vec![Event::State(ConnState::Ready)], cx)
            });
            let coord = RemoteLaunchCoordinator::try_global(cx).unwrap();
            coord.update(cx, |c, cx| {
                c.cancel(&launch.server_id, launch.request_id, cx)
            });
        });
        cx.run_until_parked();
        assert_eq!(phase(cx), RemoteLaunchPhase::Canceled);
        assert!(launches_on(&build, cx).is_empty());
        assert_eq!(draft(cx), kept);

        // Sent again, they go with one launch.
        let before = server.files.lock().unwrap().len();
        send_blank(&chat, "Fix it", cx);
        assert_eq!(phase(cx), RemoteLaunchPhase::Starting);
        let sent = launches_on(&build, cx);
        let [(_, launch)] = &sent[..] else {
            panic!("{sent:?}");
        };
        let there = format!("/srv/pastes/{}/report.pdf", before + 1);
        assert_eq!(
            launch.attachments,
            [image, file(&there, Some("/w/report.pdf"))]
        );
        assert_eq!(server.attached.lock().unwrap().last().unwrap(), b"picture");
        // They came to the server only this once more.
        assert_eq!(server.files.lock().unwrap().len(), before + 1);
    }

    /// A file dropped into the text goes to the server with the launch, which
    /// names it; a path the user typed and a folder stay as they are.
    #[gpui::test]
    fn dropped_files_go_to_the_server_with_the_launch(cx: &mut gpui::TestAppContext) {
        let (chat, _, build, cx) = beside_a_server(cx);
        let (home, _) = crate::chat::tests::store(cx);
        let server = std::sync::Arc::new(crate::remote_ports::tests::FakeForwards::default());
        cx.update(|_, cx| {
            let id = crate::hosts::ServerId::parse("srv-build").unwrap();
            let reg = crate::hosts::HostRegistry::try_global(cx).unwrap();
            reg.update(cx, |r, _| r.set_forwards(&id, server.clone()));
        });
        let file = |name: &str| {
            let path = home.path().join(name);
            std::fs::write(&path, name).unwrap();
            path
        };
        let (report, typed, removed) = (file("the report.csv"), file("typed.csv"), file("no.csv"));
        let folder = home.path().join("notes");
        std::fs::create_dir(&folder).unwrap();
        chat.update_in(cx, |c, window, cx| {
            c.launch.destination = Some(on_build(CrossHostTarget::Existing {
                path: "/srv/ledger".into(),
                branch: Some("main".into()),
            }));
            let drop = [report.clone(), folder.clone(), removed];
            let intakes = super::super::attachments::dropped(&drop, false);
            c.take_in(intakes, window, cx);
        });
        let (typed, folder) = (typed.display(), folder.display());
        let text = format!("Sum @\"{}\", as @{typed} in @{folder}/", report.display());
        send_blank(&chat, &text, cx);
        let sent = launches_on(&build, cx);
        let [(_, launch)] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!(
            launch.prompt,
            format!("Sum the report.csv, as @{typed} in @{folder}/")
        );
        assert_eq!(
            launch.attachments,
            [chasm_model::Attachment::File {
                path: "/srv/pastes/1/the report.csv".into(),
                bytes: 14,
                origin: Some(report.to_string_lossy().into_owned()),
            }]
        );
    }

    /// The files a failed launch sent are asked for again, and the user can
    /// still run the prompt where the chat is.
    #[gpui::test]
    fn sending_after_failed_files_asks_for_them_or_goes_where_the_user_says(
        cx: &mut gpui::TestAppContext,
    ) {
        use chasm_protocol::LaunchStatus;
        let (chat, local, build, cx) = beside_a_server(cx);
        let files = CurrentFiles {
            token: chasm_protocol::TransferPreviewToken {
                worktree_top: "/w".into(),
                head: "h".into(),
                index_tree: "i".into(),
                work_tree: "t".into(),
                mode: chasm_protocol::TransferMode::WorkingTree {},
                object_format: "sha1".into(),
            },
            branch: "csv-remote".into(),
            trust_setup: true,
        };
        let fail = |choice: Option<LaunchChoice>, cx: &mut gpui::VisualTestContext| {
            let session = chat.read_with(cx, |c, _| c.session);
            let request_id = chasm_protocol::LaunchRequestId(chasm_client::new_action_id());
            let launch = crate::remote_launch::tests::make_payload(request_id, "store-b", "stable");
            let server = crate::hosts::ServerId::parse("srv-build").unwrap();
            let origin = Some((crate::hosts::HostId::Local, session));
            cx.update(|_, cx| {
                let coord = RemoteLaunchCoordinator::try_global(cx).unwrap();
                coord.update(cx, |c, cx| {
                    c.submit(server, launch, origin, None, choice, cx).unwrap()
                });
            });
            let sent = launches_on(&build, cx).pop().unwrap();
            let refused = LaunchStatus::Refused {
                left: None,
                reason: "setup failed".into(),
            };
            answer_launch(&build, &sent, refused, cx);
        };
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&chat, move |_, ev: &UseCurrentFilesRequested, _| {
                seen.borrow_mut()
                    .push((ev.prompt.clone(), ev.again.clone()));
            })
        });
        let project = ProjectId("p-remote".into());
        fail(
            Some(LaunchChoice {
                project: project.clone(),
                project_name: "ledger".into(),
                place: CrossHostTarget::CurrentFiles(files.clone()),
            }),
            cx,
        );
        send_blank(&chat, "Fix it", cx);
        assert_eq!(
            asked.borrow().as_slice(),
            &[("Fix it".to_owned(), Some((project, files)))]
        );
        // A new worktree here instead.
        chat.update(cx, |c, cx| {
            assert!(c.toggle_new_worktree(cx));
            assert!(c.starts_worktree());
            assert_eq!(c.destination(cx), None);
            assert!(!c.should_submit_destination(cx));
        });
        send_blank(&chat, "Fix it", cx);
        assert_eq!(asked.borrow().len(), 1);

        // One that doesn't say where it was to run goes nowhere by itself.
        chat.update(cx, |c, cx| {
            assert!(c.toggle_new_worktree(cx));
            assert!(!c.starts_worktree());
        });
        fail(None, cx);
        let before = local.read_with(cx, |h, _| h.acted().len());
        chat.update(cx, |c, cx| assert!(c.place_unknown(cx)));
        send_blank(&chat, "Fix it", cx);
        chat.read_with(cx, |c, _| {
            assert!(
                c.launch
                    .remote_error
                    .as_deref()
                    .unwrap()
                    .contains("Choose where")
            );
        });
        local.read_with(cx, |h, _| {
            assert!(
                !(h.acted()[before..].iter())
                    .any(|(_, a)| matches!(a, Action::Send { .. } | Action::CreateWorktree { .. }))
            );
        });
    }

    #[test]
    fn a_reason_reads_as_a_sentence() {
        assert_eq!(sentence("setup failed"), "Setup failed.");
        assert_eq!(sentence("Sign in first. "), "Sign in first.");
    }
}
