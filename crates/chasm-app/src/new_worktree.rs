//! The sheet that asks for a new worktree's branch, base and first
//! prompt and creates it with an agent. Once its checkout exists the
//! agent's chat opens, where the setup goes on in a checklist and the
//! prompt waits for it; until then the sheet shows the steps and why one
//! failed. An empty branch is named from the prompt.
//!
//! Its From PR tab lists the open pull requests of the project's GitHub
//! repository, those awaiting the user's review first, filtered fuzzily as
//! the user types; a pull request's number or URL can be pasted instead.
//! chasmd checks out its branch, or opens the worktree that has it already.

use chasm_client::View;
use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::{ActionId, Harness, SessionId};
use chasm_protocol::{
    ActResult, Action, Checks, Created, FetchBody, FetchError, FetchId, FetchReq, Key,
    OpenPullRequest, ProjectId, Rejection, Row, Topic, WorktreeFailure, WorktreeOpRow, WorktreeRef,
    WorktreeStage,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, ScrollHandle, SharedString, Window, actions, div, font, prelude::*, px,
};

use crate::actions::draft::describe;
use crate::icons::{Icon, icon};
use crate::sheet::{Tone, inline, inline_error};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, Lease, SyncHub};

/// Lines of a running operation's output the sheet shows.
const LOG_LINES: usize = 12;

actions!(
    new_worktree,
    [
        Submit,
        Dismiss,
        NextField,
        PreviousField,
        NextPull,
        PreviousPull
    ]
);

/// The key context of the pull request filter.
const PR_FILTER: &str = "PrFilter";
/// Rows of pull requests shown before the list scrolls.
const PR_ROWS: f32 = 7.;
const PR_ROW_HEIGHT: f32 = 28.;

pub fn init(cx: &mut App) {
    let ctx = Some("Sheet > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", Submit, ctx),
        KeyBinding::new("tab", NextField, ctx),
        KeyBinding::new("shift-tab", PreviousField, ctx),
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("escape", Dismiss, Some("Sheet")),
    ]);
    let filter = format!("{PR_FILTER} > Editor");
    let filter = Some(filter.as_str());
    cx.bind_keys([
        KeyBinding::new("down", NextPull, filter),
        KeyBinding::new("ctrl-n", NextPull, filter),
        KeyBinding::new("up", PreviousPull, filter),
        KeyBinding::new("ctrl-p", PreviousPull, filter),
    ]);
}

/// What the sheet asks of the shell.
pub enum SheetEvent {
    Dismissed,
    /// Dismissed while creating: the shell reports how it ends.
    DismissedCreating(ActionId),
    /// The worktree's agent exists; its chat shows the rest of setup.
    Created(SessionId),
    /// A pull request's worktree was there already.
    OpenWorktree(WorktreeRef),
}

/// What the new worktree checks out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Branch,
    Pull,
}

/// The open pull requests, once asked for.
#[derive(Default)]
struct Pulls {
    /// The request on its way.
    req: Option<FetchId>,
    /// The repository and its pull requests, or why there are none.
    answer: Option<Result<(String, Vec<OpenPullRequest>), String>>,
    /// The selected one among those the filter shows.
    selected: usize,
    /// The user picked it, by arrow or click, since the filter last
    /// changed: a number typed counts until then.
    picked: bool,
    scroll: ScrollHandle,
}

enum Stage {
    Editing {
        error: Option<String>,
    },
    /// The operation, and the action whose result ends this stage: the
    /// create, or a retry of it.
    Creating {
        op: ActionId,
        ack: ActionId,
    },
    /// The agent's chat, or the worktree that was there, took over.
    Opened,
    /// The operation's ID, the action that started the run that failed,
    /// and how it failed before the agent existed.
    Failed(ActionId, ActionId, WorktreeFailure),
}

pub struct NewWorktree {
    hub: Entity<SyncHub>,
    /// The index, for the operation's row while it runs.
    index: Lease,
    project: ProjectId,
    project_name: String,
    /// What the new worktree's agent runs.
    harness: Harness,
    /// The branch, base and first prompt, in tab order.
    name: Entity<Editor>,
    base: Entity<Editor>,
    prompt: Entity<Editor>,
    source: Source,
    /// The From PR tab's filter, which takes a number or URL too.
    filter: Entity<Editor>,
    pulls: Pulls,
    /// The form came back from creating, and its first field takes the
    /// keyboard when it next draws.
    refocus: bool,
    stage: Stage,
    focus: FocusHandle,
}

impl EventEmitter<SheetEvent> for NewWorktree {}

impl Focusable for NewWorktree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl NewWorktree {
    pub fn new(
        project: ProjectId,
        project_name: String,
        harness: Harness,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let index = hub.update(cx, |hub, cx| hub.acquire(Topic::Index {}, cx));
        cx.observe(index.cell(), |this, _, cx| {
            this.index_changed(cx);
            cx.notify()
        })
        .detach();
        let field = |rows: (usize, usize), cx: &mut Context<Self>| {
            cx.new(|cx| chasm_ui::theme::editor("", move |_| field_style(rows), cx))
        };
        let name = field((1, 1), cx);
        let base = field((1, 1), cx);
        let prompt = field((3, 10), cx);
        let filter = field((1, 1), cx);
        // Each field's placeholder shows while it is empty.
        for editor in [&name, &base, &prompt, &filter] {
            cx.observe(editor, |_, _, cx| cx.notify()).detach();
        }
        cx.subscribe(&filter, |this: &mut Self, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.pulls.selected = 0;
                this.pulls.picked = false;
                this.clear_error();
                this.pulls.scroll.scroll_to_item(0);
                cx.notify();
            }
        })
        .detach();
        let handle = name.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        Self {
            hub,
            index,
            project,
            project_name,
            harness,
            name,
            base,
            prompt,
            source: Source::Branch,
            filter,
            pulls: Pulls::default(),
            refocus: false,
            stage: Stage::Editing { error: None },
            focus: cx.focus_handle(),
        }
    }

    /// From PR is the source and the project's pull requests can't be
    /// listed, so there is nothing for Create to check out.
    fn blocked(&self) -> bool {
        self.source == Source::Pull && matches!(self.pulls.answer, Some(Err(_)))
    }

    /// Starts on the From PR tab.
    pub fn show_pulls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch(Source::Pull, window, cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Editing { .. } = self.stage else {
            return;
        };
        if self.blocked() {
            return;
        }
        let name = self.name.read(cx).text().trim().to_owned();
        let base = self.base.read(cx).text().trim().to_owned();
        let prompt = self.prompt.read(cx).text().trim().to_owned();
        let pr = match self.source {
            Source::Pull => self.chosen_pull(cx),
            Source::Branch => None,
        };
        let error = if self.source == Source::Pull && pr.is_none() {
            Some("Pick a pull request, or paste its number or URL.")
        } else if self.source == Source::Pull {
            None
        } else if name.is_empty() && prompt.is_empty() {
            Some("Name the branch, or write a first prompt to name it from.")
        } else if name.chars().any(char::is_whitespace) {
            Some("A branch name has no spaces.")
        } else if base.chars().any(char::is_whitespace) {
            Some("A base branch has no spaces.")
        } else {
            None
        };
        let error = error
            .or_else(|| (!self.hub.read(cx).state().can_act()).then_some("chasmd isn't connected."));
        if let Some(error) = error {
            self.stage = Stage::Editing {
                error: Some(error.into()),
            };
            cx.notify();
            return;
        }
        let (name, base) = match pr {
            Some(_) => (String::new(), None),
            None => (name, (!base.is_empty()).then_some(base)),
        };
        let action = Action::CreateWorktree {
            project: self.project.clone(),
            name,
            base,
            pr,
            prompt: (!prompt.is_empty()).then_some(prompt),
            agent: true,
            harness: self.harness,
            from: None,
            model: None,
            effort: None,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.stage = Stage::Creating { op: id, ack: id };
        // The fields go; Escape still dismisses.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Hands over to the agent's chat once the operation made it.
    fn index_changed(&mut self, cx: &mut Context<Self>) {
        if let Stage::Creating { op, .. } = self.stage
            && let Some(session) = self.op_row(op, cx).and_then(|r| r.session)
        {
            self.open(session, cx);
        }
    }

    fn open(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.stage = Stage::Opened;
        cx.emit(SheetEvent::Created(session));
    }

    fn move_focus(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.fields();
        let at = fields
            .iter()
            .position(|f| f.read(cx).focus_handle(cx).is_focused(window))
            .unwrap_or(0);
        let next = (at as isize + by).rem_euclid(fields.len() as isize) as usize;
        let handle = fields[next].read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Stage::Creating { op, ack } = self.stage else {
            return;
        };
        if acked.id != ack {
            return;
        }
        // A failure after the checkout shows in the agent's chat.
        if let Some(session) = self.op_row(op, cx).and_then(|r| r.session) {
            self.open(session, cx);
            return;
        }
        match &acked.result {
            ActResult::Done {
                created:
                    Some(Created::Worktree {
                        session: Some(session),
                        ..
                    }),
                ..
            } => self.open(*session, cx),
            ActResult::Done {
                created:
                    Some(Created::Worktree {
                        path,
                        existing: true,
                        ..
                    }),
                ..
            } => {
                self.stage = Stage::Opened;
                cx.emit(SheetEvent::OpenWorktree(WorktreeRef {
                    project: self.project.clone(),
                    path: path.clone(),
                }));
            }
            ActResult::Done { .. } => cx.emit(SheetEvent::Dismissed),
            // Nothing was made: the form, to change what it asked.
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } if failure.stage == WorktreeStage::Plan => {
                self.stage = Stage::Editing {
                    error: Some(failure.message.clone()),
                };
                self.refocus = true;
            }
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => self.stage = Stage::Failed(op, ack, failure.clone()),
            ActResult::Rejected { reason } => {
                self.stage = Stage::Editing {
                    error: Some(describe(reason)),
                }
            }
        }
        cx.notify();
    }

    /// Forgets a failed operation the sheet showed: nothing offers to
    /// retry it once the sheet goes. The worktree stays as it is.
    fn forget_failed(&mut self, cx: &mut Context<Self>) {
        if let Stage::Failed(id, attempt, _) = self.stage
            && self.op_row(id, cx).is_some_and(|row| row.session.is_none())
        {
            self.hub.update(cx, |hub, _| {
                hub.act(Action::DismissWorktreeOp { op: id, attempt })
            });
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.forget_failed(cx);
        match self.stage {
            // Creating goes on; its agent shows in the sidebar.
            Stage::Creating { ack, .. } => cx.emit(SheetEvent::DismissedCreating(ack)),
            Stage::Opened => {}
            _ => cx.emit(SheetEvent::Dismissed),
        }
    }

    /// The running operation's row, once the index has it.
    fn op_row(&self, id: ActionId, cx: &App) -> Option<WorktreeOpRow> {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => match rows.get(&Key::WorktreeOp { id }) {
                Some(Row::WorktreeOp(row)) => Some((**row).clone()),
                _ => None,
            },
            _ => None,
        }
    }

    fn body(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        match &self.stage {
            Stage::Editing { error } => div()
                .flex()
                .flex_col()
                .gap(style::r(10.))
                .child(self.tabs(cx))
                .map(|d| match self.source {
                    Source::Branch => d
                        .child(self.field(
                            "Branch",
                            &self.name,
                            "Leave empty to name it from the prompt",
                            window,
                            cx,
                        ))
                        .child(self.field("Base", &self.base, "The default branch", window, cx)),
                    Source::Pull => d
                        .child(div().key_context(PR_FILTER).child(self.field(
                            "Pull request",
                            &self.filter,
                            "Filter, or paste a number or URL",
                            window,
                            cx,
                        )))
                        .child(self.pull_list(cx)),
                })
                .child(self.field(
                    "First prompt",
                    &self.prompt,
                    "What the agent starts on once setup is done",
                    window,
                    cx,
                ))
                .child(match error {
                    Some(error) => inline_error(error).into_any_element(),
                    None => div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(match self.source {
                            Source::Branch => {
                                "A worktree on a new branch, with an agent in it. ⇧↵ adds a line."
                            }
                            Source::Pull => {
                                "A worktree on the pull request's branch, from a fork too. \
                                 One that has it opens instead."
                            }
                        })
                        .into_any_element(),
                })
                .into_any_element(),
            Stage::Creating { op, .. } => {
                let row = self.op_row(*op, cx);
                let step = row.as_ref().map_or_else(
                    || "Creating the worktree…".to_owned(),
                    |row| match row.steps.get(row.step as usize) {
                        Some(label) => {
                            format!("Step {} of {}: {label}", row.step + 1, row.steps.len())
                        }
                        None => "Finishing…".to_owned(),
                    },
                );
                let log = row.map(|row| {
                    let skip = row.log.len().saturating_sub(LOG_LINES);
                    row.log[skip..].to_vec()
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(8.))
                    .child(
                        div()
                            .ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child(SharedString::from(step)),
                    )
                    .when_some(log.filter(|l| !l.is_empty()), |d, log| {
                        d.child(tail_well(log))
                    })
                    .into_any_element()
            }
            Stage::Opened => div().into_any_element(),
            Stage::Failed(_, _, failure) => {
                let stage = match failure.stage {
                    WorktreeStage::Plan => "The worktree can't be created",
                    WorktreeStage::Fetch => "Fetching the pull request failed",
                    WorktreeStage::Create => "Creating the worktree failed",
                    WorktreeStage::Files => "Copying or linking its files failed",
                    WorktreeStage::Hook => "A post-create hook failed",
                    WorktreeStage::Timeout => "Setup timed out",
                    WorktreeStage::Stopped => "Setup was stopped",
                    WorktreeStage::Interrupted => "chasmd stopped during setup",
                    WorktreeStage::Session => "The agent didn't start",
                    WorktreeStage::Check
                    | WorktreeStage::Settle
                    | WorktreeStage::Snapshot
                    | WorktreeStage::Remove => "Creating the worktree failed",
                };
                let exit = failure
                    .exit_code
                    .map(|c| format!(" (exit {c})"))
                    .unwrap_or_default();
                let mut log = failure.output.clone();
                if failure.truncated {
                    // Older lines were dropped.
                    log.insert_str(0, "…\n");
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(8.))
                    .child(
                        div()
                            .ty(style::ty::LABEL)
                            .text_color(style::fail())
                            .child(SharedString::from(format!("{stage}{exit}"))),
                    )
                    .child(
                        div()
                            .ty(style::ty::LABEL)
                            .text_color(style::text2())
                            .child(SharedString::from(failure.message.clone())),
                    )
                    .when(!log.trim().is_empty(), |d| {
                        d.child(log_well("hook-log", log))
                    })
                    .into_any_element()
            }
        }
    }
}

impl NewWorktree {
    /// The fields of the tab shown, in tab order.
    fn fields(&self) -> Vec<&Entity<Editor>> {
        match self.source {
            Source::Branch => vec![&self.name, &self.base, &self.prompt],
            Source::Pull => vec![&self.filter, &self.prompt],
        }
    }

    /// An error shown about what was typed goes once it changes.
    fn clear_error(&mut self) {
        if let Stage::Editing { error } = &mut self.stage {
            *error = None;
        }
    }

    fn switch(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        if self.source == source || !matches!(self.stage, Stage::Editing { .. }) {
            return;
        }
        self.source = source;
        self.stage = Stage::Editing { error: None };
        // Asked once, and again after a failure.
        let listed = matches!(self.pulls.answer, Some(Ok(_)));
        if source == Source::Pull && self.pulls.req.is_none() && !listed {
            self.pulls.answer = None;
            self.ask_pulls(cx);
        }
        let handle = self.fields()[0].read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn ask_pulls(&mut self, cx: &mut Context<Self>) {
        let what = FetchReq::PullRequests {
            project: self.project.clone(),
        };
        let me = cx.weak_entity();
        self.pulls.req = Some(
            self.hub
                .update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched)),
        );
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if Some(fetched.req) != self.pulls.req {
            return;
        }
        self.pulls.req = None;
        self.pulls.answer = Some(match &fetched.body {
            Ok(FetchBody::PullRequests { repo, pulls }) => Ok((repo.clone(), pulls.clone())),
            Ok(other) => Err(format!("unexpected answer {other:?}")),
            Err(FetchError::Internal { message }) => Err(message.clone()),
            Err(e) => Err(format!("{e:?}")),
        });
        self.pulls.selected = 0;
        cx.notify();
    }

    /// The pull requests the filter shows: those awaiting the user's
    /// review first, then by how well they match, then as listed.
    fn filtered(&self, cx: &App) -> Vec<&OpenPullRequest> {
        let Some(Ok((_, pulls))) = &self.pulls.answer else {
            return Vec::new();
        };
        let query = self.filter.read(cx).text().trim().to_owned();
        let query = query.strip_prefix('#').unwrap_or(&query);
        let mut shown: Vec<_> = pulls
            .iter()
            .enumerate()
            .filter_map(|(at, p)| {
                let text = format!("{} {} {}", p.number, p.title, p.author);
                crate::chat::completion::score(query, &text).map(|score| (p, score, at))
            })
            .collect();
        let number = query.parse::<u64>().ok();
        shown.sort_by_key(|(p, score, at)| {
            (Some(p.number) != number, !p.review_requested, -score, *at)
        });
        shown.into_iter().map(|(p, ..)| p).collect()
    }

    /// The filter as typed: a number, `#` and a number, or a URL.
    fn typed_pull(&self, cx: &App) -> Option<String> {
        let text = self.filter.read(cx).text().trim().to_owned();
        let number = text.strip_prefix('#').unwrap_or(&text);
        let url = text.to_ascii_lowercase();
        let url = url.contains("github.com/") && url.contains("/pull/");
        (number.parse::<u64>().is_ok() || url).then_some(text)
    }

    /// The listed pull request the tab would check out: the one picked,
    /// else unless a number or URL is typed, the first shown, or the one
    /// of the number typed.
    fn chosen_row(&self, cx: &App) -> Option<usize> {
        let shown = self.filtered(cx);
        let at = self.pulls.selected.min(shown.len().checked_sub(1)?);
        if self.pulls.picked {
            return Some(at);
        }
        match self.typed_pull(cx) {
            Some(text) => {
                let number = text.trim_start_matches('#').parse::<u64>().ok();
                (number.is_some() && shown.first().map(|p| p.number) == number).then_some(0)
            }
            None => Some(at),
        }
    }

    /// What the From PR tab would check out: the chosen row, named with
    /// its repository, else a number or URL typed.
    fn chosen_pull(&self, cx: &App) -> Option<String> {
        let Some(Ok((repo, _))) = &self.pulls.answer else {
            return self.typed_pull(cx);
        };
        match self.chosen_row(cx) {
            Some(at) => self
                .filtered(cx)
                .get(at)
                .map(|p| format!("https://github.com/{repo}/pull/{}", p.number)),
            None => self.typed_pull(cx),
        }
    }

    fn move_pull(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.filtered(cx).len();
        if n == 0 {
            return;
        }
        self.pulls.selected = match self.chosen_row(cx) {
            Some(at) => (at as isize + by).rem_euclid(n as isize) as usize,
            None if by > 0 => 0,
            None => n - 1,
        };
        self.pulls.picked = true;
        self.pulls.scroll.scroll_to_item(self.pulls.selected);
        cx.notify();
    }

    /// The Branch and From PR switch.
    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tab = |id: &'static str, label: &'static str, source: Source| {
            let on = self.source == source;
            div()
                .id(id)
                .h(style::r(24.))
                .px(style::r(10.))
                .flex()
                .items_center()
                .rounded(style::radius::R6)
                .ty(style::ty::LABEL)
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(on, |d| d.bg(style::panel2()).text_color(style::strong()))
                .when(!on, |d| {
                    d.text_color(style::muted())
                        .hover(|s| s.text_color(style::text()))
                })
                .on_click(cx.listener(move |this, _, window, cx| this.switch(source, window, cx)))
                .child(label)
        };
        div()
            .flex()
            .gap(style::r(2.))
            .p(style::r(2.))
            .rounded(style::radius::R7)
            .border_1()
            .border_color(style::border())
            .bg(style::bg())
            .self_start()
            .child(tab("source-branch", "Branch", Source::Branch))
            .child(tab("source-pr", "From PR", Source::Pull))
    }

    /// The pull requests to pick from, or why there are none.
    fn pull_list(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let note = |text: String, fail: bool| {
            div()
                .h(style::r(PR_ROW_HEIGHT))
                .flex()
                .items_center()
                .px(style::r(10.))
                .ty(style::ty::LABEL)
                .text_color(if fail { style::fail() } else { style::faint() })
                .child(SharedString::from(text))
                .into_any_element()
        };
        let pulls = match &self.pulls.answer {
            None => return note("Loading pull requests…".into(), false),
            Some(Err(e)) => {
                let (tone, text) = pulls_problem(e);
                return div()
                    .py(style::r(4.))
                    .child(inline(tone, &text))
                    .into_any_element();
            }
            Some(Ok((repo, pulls))) if pulls.is_empty() => {
                return note(format!("{repo} has no open pull requests."), false);
            }
            Some(Ok(_)) => self.filtered(cx),
        };
        if pulls.is_empty() {
            return match self.typed_pull(cx) {
                Some(text) => note(format!("Create checks out {text}."), false),
                None => note("No pull request matches.".into(), false),
            };
        }
        let chosen = self.chosen_row(cx);
        let rows: Vec<_> = pulls
            .iter()
            .enumerate()
            .map(|(at, p)| self.pull_row(at, p, chosen == Some(at), cx))
            .collect();
        div()
            .id("pull-list")
            .flex()
            .flex_col()
            // The rows, the padding and the edge: border-box sizing counts
            // all three.
            .max_h(style::r(PR_ROWS * PR_ROW_HEIGHT + 6. + 2.))
            .overflow_y_scroll()
            .track_scroll(&self.pulls.scroll)
            .p(style::r(3.))
            .rounded(style::radius::R6)
            .border_1()
            .border_color(style::border())
            .bg(style::bg())
            .children(rows)
            .child(
                chasm_ui::scroll_edges::scroll_edges(&self.pulls.scroll).rounded(style::radius::R6),
            )
            .into_any_element()
    }

    fn pull_row(
        &self,
        at: usize,
        pull: &OpenPullRequest,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mark = pull.checks.map(|checks| {
            let (glyph, color) = match checks {
                Checks::Passing => (Icon::ChecksPassing, style::run()),
                Checks::Failing => (Icon::ChecksFailing, style::fail()),
                Checks::Pending => (Icon::ChecksPending, style::wait()),
            };
            icon(glyph, style::icon::I9).text_color(color)
        });
        let number = pull.number;
        div()
            .id(("pull-row", at))
            .flex_none()
            .h(style::r(PR_ROW_HEIGHT))
            .px(style::r(8.))
            .flex()
            .items_center()
            .gap(style::r(8.))
            .rounded(style::radius::R4)
            .cursor_pointer()
            .ty(style::ty::LABEL)
            .when(selected, |d| d.bg(style::sel()))
            .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.pulls.selected = at;
                    this.pulls.picked = true;
                    this.clear_error();
                    let handle = this.filter.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(style::r(10.))
                    .flex()
                    .justify_center()
                    .when_some(mark, |d, m| d.child(m)),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(style::muted())
                    .child(SharedString::from(format!("#{number}"))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(if pull.draft {
                        style::muted()
                    } else {
                        style::text()
                    })
                    .child(SharedString::from(pull.title.clone())),
            )
            .when(pull.review_requested, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(style::r(6.))
                        .rounded(style::radius::R4)
                        .bg(style::alpha(style::accent(), 0.16))
                        .ty(style::ty::CAPTION)
                        .text_color(style::accent())
                        .child("Review"),
                )
            })
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::LABEL)
                    .text_color(style::faint())
                    .child(SharedString::from(pull.author.clone())),
            )
    }

    /// A labelled field, with `placeholder` while it is empty.
    fn field(
        &self,
        label: &'static str,
        editor: &Entity<Editor>,
        placeholder: &'static str,
        window: &Window,
        cx: &App,
    ) -> gpui::Div {
        let focused = editor.read(cx).focus_handle(cx).is_focused(window);
        let empty = editor.read(cx).text().is_empty();
        div()
            .flex()
            .flex_col()
            .gap(style::r(5.))
            .child(
                div()
                    .ty(style::ty::LABEL)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::text2())
                    .child(label),
            )
            .child(
                div()
                    .relative()
                    .border_1()
                    .rounded(style::radius::R6)
                    .bg(style::bg())
                    .map(|field| {
                        if focused {
                            field
                                .border_color(style::accent())
                                .child(chasm_ui::focus_ring(
                                    style::radius::R6,
                                    px(3.),
                                    style::alpha(style::accent(), 0.22).into(),
                                ))
                        } else {
                            field
                                .border_color(style::border())
                                .hover(|s| s.border_color(style::edge()))
                        }
                    })
                    .child(editor.clone())
                    .when(empty, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(style::r(6.))
                                .left(style::r(10.))
                                .ty(style::ty::UI)
                                .text_color(style::faint())
                                .child(placeholder),
                        )
                    }),
            )
    }
}

/// The newest lines of running output, the last one at the bottom of a
/// monospace well and older ones cut off above it.
fn tail_well(lines: Vec<String>) -> gpui::Div {
    well(div())
        .flex()
        .flex_col()
        .justify_end()
        .overflow_hidden()
        .children(
            lines
                .into_iter()
                .map(|line| div().flex_none().child(SharedString::from(line))),
        )
}

/// Hook output in a scrolling monospace well.
fn log_well(id: &'static str, log: String) -> chasm_ui::scroll_edges::Shaded {
    chasm_ui::scroll_edges::shaded(
        well(div().id(id).overflow_y_scroll())
            .child(chasm_ui::selectable::SelectableText::new(id, log)),
    )
    .rounded(style::radius::R6)
}

fn well<E: Styled>(el: E) -> E {
    el.h(style::r(132.))
        .px(style::r(10.))
        .py(style::r(8.))
        .rounded(style::radius::R6)
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
}

/// The dark ring and long drop shadow under a modal sheet or picker.
pub(crate) fn modal_shadow() -> Vec<gpui::BoxShadow> {
    vec![
        chasm_ui::shadow(gpui::black().opacity(0.55), 0., 0., 1.),
        chasm_ui::shadow(gpui::black().opacity(0.6), 28., 70., 0.),
    ]
}

/// How to tell the user that the pull requests can't be listed, from
/// chasmd's reason. A project without a GitHub remote has no pull requests
/// to open, which is nothing the user got wrong; a missing or signed-out
/// `gh` says what to do about it.
fn pulls_problem(reason: &str) -> (Tone, String) {
    if reason.contains("no GitHub remote") {
        (
            Tone::Quiet,
            "No GitHub remote: add one to open pull requests.".into(),
        )
    } else if reason.contains("gh is not installed") {
        (
            Tone::Error,
            "Install the GitHub CLI (gh) to list pull requests.".into(),
        )
    } else if reason.contains("gh is not signed in") {
        (
            Tone::Error,
            "Sign in with gh auth login to list pull requests.".into(),
        )
    } else {
        (Tone::Error, crate::sheet::sentence_case(reason))
    }
}

fn field_style(rows: (usize, usize)) -> EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    EditorStyle {
        font: font(chasm_editor::platform::ui_font()),
        font_size: style::ty::UI.design_size(),
        line_height: style::ty::UI.design_line(),
        padding_x: px(9.),
        padding_top: px(4.),
        padding_bottom: px(4.),
        text: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some(rows),
        ..palette.editor_style()
    }
}

fn sheet_button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
    let (bg, fg) = if primary {
        (style::accent(), style::on_accent())
    } else {
        (style::panel2(), style::text())
    };
    div()
        .id(id)
        .h(style::r(26.))
        .px(style::r(11.))
        .flex()
        .items_center()
        .rounded(style::radius::R6)
        .border_1()
        .border_color(if primary {
            style::accent()
        } else {
            style::edge()
        })
        .bg(bg)
        .text_color(fg)
        .ty(style::ty::LABEL)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(label)
}

impl Render for NewWorktree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            let handle = self.fields()[0].read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        let editing = matches!(self.stage, Stage::Editing { .. });
        let can_act = self.hub.read(cx).state().can_act() && !self.blocked();
        let failed = matches!(self.stage, Stage::Failed(..));
        // A failure that kept its operation can run again from its step.
        let retry = match self.stage {
            Stage::Failed(op, attempt, _) if self.op_row(op, cx).is_some() => Some((op, attempt)),
            _ => None,
        };
        let buttons = div()
            .flex()
            .gap(style::r(8.))
            .justify_end()
            .child(
                sheet_button(
                    "sheet-cancel",
                    if editing { "Cancel" } else { "Close" },
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
            )
            .when(editing, |d| {
                d.child(
                    sheet_button("sheet-create", "Create", true)
                        .when(!can_act, |b| b.opacity(0.45).cursor_default())
                        .when(can_act, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                        }),
                )
            })
            .when(failed, |d| {
                d.child(
                    sheet_button("sheet-again", "Edit", retry.is_none()).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.forget_failed(cx);
                            this.stage = Stage::Editing { error: None };
                            let handle = this.fields()[0].read(cx).focus_handle(cx);
                            window.focus(&handle, cx);
                            cx.notify();
                        },
                    )),
                )
            })
            .when_some(retry.filter(|_| can_act), |d, (op, attempt)| {
                d.child(
                    sheet_button("sheet-retry", "Retry", true).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let ack = this.hub.update(cx, |hub, _| {
                                hub.act(Action::RetryWorktreeOp { op, attempt })
                            });
                            this.stage = Stage::Creating { op, ack };
                            cx.notify();
                        },
                    )),
                )
            });
        // The backdrop takes clicks so the window behind doesn't.
        div()
            .id("sheet-backdrop")
            .key_context("Sheet")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Submit, window, cx| this.submit(window, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
            .on_action(
                cx.listener(|this, _: &NextField, window, cx| this.move_focus(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousField, window, cx| this.move_focus(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &NextPull, _, cx| this.move_pull(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousPull, _, cx| this.move_pull(-1, cx)))
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(window.viewport_size().height * 0.13)
            .bg(style::modal_scrim())
            .child(
                chasm_ui::scroll_edges::shaded(
                    div()
                        .id("new-worktree-panel")
                        .w(style::r(520.))
                        .max_w(window.viewport_size().width - px(48.))
                        .max_h(window.viewport_size().height * 0.8)
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(style::r(12.))
                        .px(style::r(18.))
                        .py(style::r(16.))
                        .rounded(style::radius::R12)
                        .border_1()
                        .border_color(style::edge())
                        .bg(style::panel())
                        .shadow(modal_shadow())
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .items_baseline()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .ty(style::ty::BODY)
                                        .text_color(style::strong())
                                        .child("New worktree"),
                                )
                                .child(
                                    div().ty(style::ty::LABEL).text_color(style::muted()).child(
                                        SharedString::from(format!("in {}", self.project_name)),
                                    ),
                                ),
                        )
                        .child(self.body(window, cx))
                        .child(buttons),
                )
                .rounded(style::radius::R12),
            )
    }
}

#[cfg(test)]
mod pulls_problem_tests {
    use super::*;

    #[test]
    fn a_project_without_a_remote_is_not_an_error() {
        let (tone, text) = pulls_problem("the project has no GitHub remote");
        assert!(tone == Tone::Quiet);
        assert_eq!(text, "No GitHub remote: add one to open pull requests.");
    }

    #[test]
    fn a_signed_out_gh_says_how_to_sign_in() {
        let (tone, text) = pulls_problem("gh is not signed in to github.com");
        assert!(tone == Tone::Error);
        assert_eq!(text, "Sign in with gh auth login to list pull requests.");
    }

    #[test]
    fn other_reasons_are_shown_as_sentences() {
        assert_eq!(pulls_problem("timed out").1, "Timed out.");
    }
}
