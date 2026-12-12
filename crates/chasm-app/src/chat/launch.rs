//! Where a blank session's agent runs, besides where it is: in a new
//! worktree, whose branch and base are two fields in the composer's head,
//! or on a pull request's branch. ⌘N turns the fields on and off; the
//! project before them opens a menu of where else the agent can run (the
//! main checkout, another worktree, a pull request), and a chevron after
//! the base one of the branches to start from. Sending creates the
//! worktree with the draft as its agent's first prompt, and the new
//! agent's chat takes over while the setup goes on in it. A branch left
//! empty is named from the prompt by chasmd before the worktree is made,
//! which the head shows, with a way to stop it and keep the draft.
//!
//! The branch field also takes `#123` or a pull request's URL, which start
//! the agent on that pull request instead.

use chasm_client::View;
use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, Checks, Created, FetchBody, FetchError, FetchId, FetchReq, Key,
    OpenPullRequest, ProjectId, Rejection, Row, WorktreeOpRow, WorktreeRef, WorktreeStage,
};
use chasm_ui::menu::MenuTrigger as _;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, Focusable, KeyBinding, ScrollHandle,
    SharedString, Window, actions, anchored, deferred, div, prelude::*, px,
};

use super::facts::{Place, ProjectWorktree};
use super::ui::text_button;
use super::{ChatView, Mode};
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
/// Rows the menu shows before it scrolls.
const ROWS: f32 = 9.;
const ROW_HEIGHT: f32 = 28.;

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

/// What the chat keeps of where its blank session starts.
#[derive(Default)]
pub(super) struct Launch {
    new: Option<NewWorktree>,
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

/// A pull request the agent starts on, as the create asks for it.
#[derive(Clone)]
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
    Pulls,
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
    /// The branch exists already: the create checks it out as it is.
    reuse: bool,
    /// The create on its way, and so the operation it runs as.
    op: Option<ActionId>,
    /// The create names its branch before its operation starts.
    naming: bool,
    /// Its naming was asked to stop: a stop's rejection says nothing.
    stopping: bool,
    error: Option<String>,
    branches: Remote<Vec<String>>,
    pulls: Remote<(String, Vec<OpenPullRequest>)>,
}

/// What a row of the menu does when picked.
#[derive(Clone)]
enum Pick {
    Worktree(WorktreeRef),
    NewWorktree,
    FromPull,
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
    review: bool,
    checks: Option<Checks>,
    /// A problem, drawn as a band rather than a faint line.
    alert: bool,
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
            review: false,
            checks: None,
            alert: false,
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

    /// Why the list can't be shown: a band the eye catches.
    fn alert(text: impl Into<String>) -> Self {
        Self {
            alert: true,
            ..Self::note(text)
        }
    }

    /// A choice that isn't available, with the reason on its right.
    fn off(icon: Icon, label: impl Into<String>, why: impl Into<String>) -> Self {
        Self {
            pick: None,
            icon: Some(icon),
            detail: Some(why.into()),
            ..Self::new(Pick::NewWorktree, icon, label)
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
    let text = text.trim();
    let number = match text.strip_prefix('#') {
        Some(n) => n,
        None => {
            // `/pull/45`, then perhaps `/files`, `?w=1` or `#issuecomment-2`.
            let lower = text.to_ascii_lowercase();
            if !lower.contains("github.com/") {
                return None;
            }
            let at = lower.find("/pull/")?;
            text[at + "/pull/".len()..]
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default()
        }
    };
    let number: u64 = number.parse().ok()?;
    Some(Chosen {
        arg: text.to_owned(),
        label: format!("#{number}"),
        title: String::new(),
    })
}

/// Whether git would refuse the name for a branch.
fn invalid_name(name: &str) -> bool {
    name.chars()
        .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name.starts_with(['-', '/'])
        || name.ends_with(['/', '.'])
        || name.ends_with(".lock")
        || name == "@"
        || name.starts_with('.')
        || name.contains("/.")
        || name.contains(".lock/")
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
                            new.reuse = false;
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
                    reuse: false,
                    op: None,
                    naming: false,
                    stopping: false,
                    error: None,
                    branches: Remote::default(),
                    pulls: Remote::default(),
                });
                cx.emit(WorktreeFormChanged(true));
                self.ask_branches(cx);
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
            hub.fetch_to(FetchReq::Branches { project }, me, Self::launch_fetched)
        });
        if let Some(new) = &mut self.launch.new {
            new.branches = Remote {
                req: Some(id),
                answer: None,
            };
        }
    }

    fn ask_pulls(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project_id() else {
            return;
        };
        let me = cx.weak_entity();
        let id = self.hub.update(cx, |hub, _| {
            hub.fetch_to(FetchReq::PullRequests { project }, me, Self::launch_fetched)
        });
        if let Some(new) = &mut self.launch.new {
            new.pulls = Remote {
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
            new.branches = Remote {
                req: None,
                answer: Some(match &fetched.body {
                    Ok(FetchBody::Branches { branches }) => Ok(branches.clone()),
                    Ok(other) => Err(format!("unexpected answer {other:?}")),
                    Err(e) => Err(why(e)),
                }),
            };
        } else if Some(fetched.req) == new.pulls.req {
            new.pulls = Remote {
                req: None,
                answer: Some(match &fetched.body {
                    Ok(FetchBody::PullRequests { repo, pulls }) => {
                        Ok((repo.clone(), pulls.clone()))
                    }
                    Ok(other) => Err(format!("unexpected answer {other:?}")),
                    Err(e) => Err(why(e)),
                }),
            };
        } else {
            return;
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

    /// Closes the location, base or pull request menu, if one is open.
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
        let stale = match kind {
            Kind::Pulls => new.pulls.answer.is_none() && new.pulls.req.is_none(),
            Kind::Base => matches!(new.branches.answer, Some(Err(_))),
            // The menu's pull request row and typed numbers depend on it.
            Kind::Location => new.pulls.answer.is_none() && new.pulls.req.is_none(),
        };
        window.focus(&handle, cx);
        if stale {
            match kind {
                Kind::Pulls | Kind::Location => self.ask_pulls(cx),
                _ => self.ask_branches(cx),
            }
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
            .is_some_and(|n| n.pull.is_none() && !n.reuse)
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
                self.close_picker(window, cx);
            }
            Pick::FromPull => {
                new.picker = None;
                self.open_picker(Kind::Pulls, window, cx);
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
                new.branch.update(cx, |e, cx| e.set_text("", cx));
                self.close_picker(window, cx);
            }
            Pick::Named(name) => {
                new.pull = None;
                new.branch.update(cx, |e, cx| e.set_text(&name, cx));
                self.close_picker(window, cx);
            }
        }
        cx.notify();
    }

    /// The branch the project's main checkout is on: what an empty base
    /// means.
    fn default_branch(&self) -> Option<String> {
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
        let mut all = all.clone();
        let at = self
            .default_branch()
            .and_then(|d| all.iter().position(|b| *b == d));
        if let Some(at) = at {
            let default = all.remove(at);
            all.insert(0, default);
        }
        all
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
                    rows.push(match &new.pulls.answer {
                        Some(Err(why)) => PickRow::off(Icon::Pr, "From pull request…", why),
                        _ => PickRow::new(Pick::FromPull, Icon::Pr, "From pull request…")
                            .detail("a branch of a PR, forks too"),
                    });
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
                        let listed = match &new.pulls.answer {
                            Some(Ok((_, pulls))) if !query.contains('/') => Some(
                                pulls
                                    .iter()
                                    .any(|p| format!("#{}", p.number) == chosen.label),
                            ),
                            _ => None,
                        };
                        if listed == Some(false) {
                            rows.push(PickRow::note(format!(
                                "No open pull request {}",
                                chosen.label
                            )));
                        } else {
                            let label = format!("Pull request {}", chosen.label);
                            rows.push(PickRow::new(Pick::Pull(chosen), Icon::Pr, label));
                        }
                    }
                    rows.extend(hits.into_iter().map(shown));
                    if !exact && typed.is_none() && !invalid_name(&query) {
                        rows.push(
                            PickRow::new(Pick::Named(query.clone()), Icon::Plus, "New worktree")
                                .detail(query.clone()),
                        );
                    }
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
            Kind::Pulls => match &new.pulls.answer {
                None => rows.push(PickRow::note("Loading pull requests…")),
                Some(Err(e)) => rows.push(PickRow::alert(e.clone())),
                Some(Ok((repo, pulls))) => {
                    let number = bare.parse::<u64>().ok();
                    let mut shown: Vec<_> = pulls
                        .iter()
                        .enumerate()
                        .filter_map(|(at, p)| {
                            let text = format!("{} {} {}", p.number, p.title, p.author);
                            let score = if query.is_empty() {
                                Some(0)
                            } else {
                                chasm_core::fuzzy::score(&bare, &text)
                            }?;
                            Some((p, score, at))
                        })
                        .collect();
                    shown.sort_by_key(|(p, score, at)| {
                        (Some(p.number) != number, !p.review_requested, -score, *at)
                    });
                    if shown.is_empty() {
                        if let Some(chosen) = typed_pull(&query) {
                            let label = format!("Pull request {}", chosen.label);
                            rows.push(PickRow::new(Pick::Pull(chosen), Icon::Pr, label));
                        } else if pulls.is_empty() {
                            rows.push(PickRow::note(format!("{repo} has no open pull requests")));
                        } else {
                            rows.push(PickRow::note("No pull request matches"));
                        }
                    }
                    for (p, ..) in shown {
                        let chosen = Chosen {
                            arg: format!("https://github.com/{repo}/pull/{}", p.number),
                            label: format!("#{}", p.number),
                            title: p.title.clone(),
                        };
                        let has = facts.worktrees.iter().any(|w| w.pr == Some(p.number));
                        let mut tags = Vec::new();
                        if p.draft {
                            tags.push("draft".to_owned());
                        }
                        if !p.fork.is_empty() {
                            tags.push(format!("fork · {}", p.fork));
                        }
                        if has {
                            tags.push("has a worktree · opens it".to_owned());
                        } else if !p.branch.is_empty() {
                            tags.push(p.branch.clone());
                        }
                        let mut row = PickRow::new(
                            Pick::Pull(chosen),
                            Icon::Pr,
                            format!("#{} {}", p.number, p.title),
                        )
                        .detail(tags.join(" · "));
                        row.review = p.review_requested;
                        row.checks = p.checks;
                        rows.push(row);
                    }
                }
            },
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
                    if row.alert {
                        return d
                            .h_auto()
                            .min_h(style::r(ROW_HEIGHT))
                            .py(style::space::S6)
                            .bg(style::alpha(style::wait(), 0.12))
                            .text_color(style::text())
                            .child(
                                icon(Icon::Info, style::icon::I12)
                                    .flex_none()
                                    .text_color(style::wait()),
                            )
                            .child(div().min_w_0().child(SharedString::from(row.label)))
                            .into_any_element();
                    }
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
                let mark = row.checks.map(|checks| {
                    let (glyph, color) = match checks {
                        Checks::Passing => (Icon::ChecksPassing, style::run()),
                        Checks::Failing => (Icon::ChecksFailing, style::fail()),
                        Checks::Pending => (Icon::ChecksPending, style::wait()),
                    };
                    icon(glyph, style::icon::I9).text_color(color)
                });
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
                    .children(mark)
                    .when(row.review, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(style::space::S6)
                                .rounded(style::radius::R4)
                                .bg(style::alpha(style::accent(), 0.16))
                                .ty(style::ty::CAPTION)
                                .text_color(style::accent())
                                .child("Review"),
                        )
                    })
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
            Kind::Base => (Some("Start from"), "Filter branches"),
            Kind::Pulls => (Some("Pull requests"), "Filter, or paste a number or link"),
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
                        let pulls = this
                            .launch
                            .new
                            .as_ref()
                            .and_then(|n| n.picker.as_ref())
                            .is_some_and(|p| p.kind == Kind::Pulls);
                        if pulls {
                            if let Some(new) = &mut this.launch.new {
                                new.picker = None;
                            }
                            this.open_picker(Kind::Location, window, cx);
                        } else {
                            this.close_picker(window, cx);
                        }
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
                    .child(chasm_ui::scroll_edges::scroll_edges(&picker.scroll)),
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
                    .child(hint(
                        &["esc"],
                        if picker.kind == Kind::Pulls {
                            "back"
                        } else {
                            "close"
                        },
                    ))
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

    // ---- send ----

    /// What is wrong with the branch typed.
    fn problem(&self, cx: &App) -> Option<Problem> {
        let new = self.launch.new.as_ref()?;
        if new.pull.is_some() || new.reuse {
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
            Some(Ok(all)) if all.contains(&name) => Some(Problem::BranchOnly(name)),
            _ => None,
        }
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
        let name = if pull.is_some() { String::new() } else { typed };
        let base = new.base.read(cx).text().trim().to_owned();
        let prompt = self.draft_text(cx).trim().to_owned();
        let attachments = self
            .actions
            .read(cx)
            .draft(self.session)
            .map(|d| d.attachments().to_vec())
            .unwrap_or_default();
        // The problem under the head says what, when there is one.
        let error = if prompt.is_empty() && attachments.is_empty() {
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
        let naming = name.is_empty() && !onto_pull && !prompt.is_empty();
        let action = Action::CreateWorktree {
            project,
            name,
            base: (!onto_pull && !base.is_empty()).then_some(base),
            pr: pull,
            prompt: (!prompt.is_empty()).then_some(prompt),
            attachments,
            agent: true,
            harness,
            from: None,
            // The blank session's own choices carry over, except onto a
            // pull request, which chasmd takes none for.
            model: facts.model.clone().filter(|_| !onto_pull),
            effort: facts.effort.clone().filter(|_| !onto_pull),
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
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

    /// The operation's row, once the index has it.
    fn launch_op(&self, id: ActionId, cx: &App) -> Option<WorktreeOpRow> {
        match self.hub.read(cx).view(&self.index.lease) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id }) {
                Some(Row::WorktreeOp(row)) => Some((**row).clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Hands over to the agent's chat once the operation made its session:
    /// this blank one, its prompt now the agent's, goes.
    pub(super) fn launch_progress(&mut self, cx: &mut Context<Self>) {
        let Some(op) = self.launch.new.as_ref().and_then(|n| n.op) else {
            return;
        };
        if let Some(session) = self.launch_op(op, cx).and_then(|r| r.session) {
            self.launched(session, cx);
        }
    }

    pub(super) fn launch_acked(&mut self, acked: &crate::sync::Acked, cx: &mut Context<Self>) {
        let Some(op) = self.launch.new.as_ref().and_then(|n| n.op) else {
            return;
        };
        if acked.id != op {
            return;
        }
        if let Some(session) = self.launch_op(op, cx).and_then(|r| r.session) {
            return self.launched(session, cx);
        }
        let failed = |this: &mut Self, why: String, cx: &mut Context<Self>| {
            this.set_launch_op(None, cx);
            if let Some(new) = &mut this.launch.new {
                new.error = Some(why);
            }
            cx.notify();
        };
        match &acked.result {
            ActResult::Done {
                created:
                    Some(Created::Worktree {
                        session: Some(session),
                        ..
                    }),
                ..
            } => self.launched(*session, cx),
            // A worktree had the pull request's branch already.
            ActResult::Done {
                created: Some(Created::Worktree { path, .. }),
                ..
            } => {
                let at = self.project_id().map(|project| WorktreeRef {
                    project,
                    path: path.clone(),
                });
                self.dismiss_worktree_form(cx);
                if let Some(at) = at {
                    cx.emit(WorktreeChosen(at));
                }
                cx.notify();
            }
            ActResult::Done { .. } => failed(self, "Nothing was started.".into(), cx),
            // Stopped while naming, as asked.
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } if failure.stage == WorktreeStage::Stopped
                && self.launch.new.as_ref().is_some_and(|n| n.stopping) =>
            {
                self.set_launch_op(None, cx);
                cx.notify();
            }
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => failed(self, failure.message.clone(), cx),
            ActResult::Rejected { reason } => {
                failed(self, crate::actions::draft::describe(reason), cx)
            }
        }
    }

    fn launched(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.set_launch_op(None, cx);
        self.dismiss_worktree_form(cx);
        // Its prompt went with the worktree; the blank session closes.
        let own = self.session;
        self.actions.update(cx, |a, cx| {
            a.edited(own, "", cx);
            a.set_attachments(own, Vec::new(), cx);
        });
        // Archive discards the blank session once chasmd has the empty draft.
        self.actions
            .update(cx, |a, cx| a.archive_once_saved(own, cx));
        cx.emit(WorktreeStarted(session));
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
                            Some("⌥L"),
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
        let row = new.op.and_then(|op| self.launch_op(op, cx));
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
                .child(
                    text_button("launch-change-pull", "Change", can_act).when(can_act, |b| {
                        b.on_menu_click(
                            self.picker_owner(cx),
                            cx.listener(|this, _, window, cx| {
                                this.open_picker(Kind::Pulls, window, cx)
                            }),
                        )
                    }),
                )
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
            let row = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(style::space::S6)
                    .key_context(CONTEXT)
                    .on_action(cx.listener(Self::launch_done))
                    .child(field(
                        &new.branch,
                        200.,
                        "named on send".into(),
                        "The new branch's name. Left empty, a model names it from your prompt when you send.",
                        None,
                        bad,
                    ));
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
            } else if new.reuse {
                row.child(
                    div()
                        .flex_none()
                        .text_color(style::faint())
                        .child("existing branch, checked out as it is"),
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
                                crate::tooltip::keyed("Choose the starting branch", Some("⌥B"), cx)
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(new) = &mut this.launch.new {
                                new.reuse = true;
                            }
                            cx.notify();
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
                recall: Vec::new(),
                blank: true,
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

    #[test]
    fn a_pull_request_is_a_number_or_a_url() {
        assert_eq!(typed_pull("#123").map(|c| c.label), Some("#123".into()));
        assert_eq!(
            typed_pull("https://github.com/o/r/pull/45/").map(|c| c.label),
            Some("#45".into())
        );
        for url in [
            "https://github.com/o/r/pull/45/files",
            "https://github.com/o/r/pull/45#issuecomment-1",
            "https://github.com/o/r/pull/45?w=1",
        ] {
            assert_eq!(
                typed_pull(url).map(|c| c.label),
                Some("#45".into()),
                "{url}"
            );
        }
        assert!(typed_pull("https://github.com/o/r/pull/").is_none());
        assert!(typed_pull("https://github.com/o/r/pull/files").is_none());
        assert!(typed_pull("123").is_none());
        assert!(typed_pull("feature/x").is_none());
    }

    #[test]
    fn git_refuses_these_names() {
        for bad in [
            "a b", "a..b", "-a", "a/", "a.lock", "a~1", "a//b", "a@{1}", "@", ".a", "a/.b",
            "a.lock/b",
        ] {
            assert!(invalid_name(bad), "{bad}");
        }
        for good in ["fix/utf8-paths", "a.b", "v1"] {
            assert!(!invalid_name(good), "{good}");
        }
    }
}
