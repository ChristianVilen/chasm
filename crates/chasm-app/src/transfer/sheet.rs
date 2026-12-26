//! GPUI modal sheets for optional file transfers (Plan E.3):
//! - **Copy from This Mac…** (`SeedMachine`)
//! - **Use current files** (`UseCurrentFilesMachine`)
//! - **Bring changes back…** (`BringBackMachine`)

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::Attachment;
use chasm_protocol::{
    LaunchRequestId, MAX_TRANSFER_BUNDLE_BYTES, TransferFileEntry, TransferMode, TransferPreview,
    WorktreeRef,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    SharedString, Subscription, Window, div, prelude::*,
};

use crate::chooser::Dismiss;
use crate::dev_control::maybe_target;
use crate::fmt::bytes;
use crate::hosts::{HostChange, HostId, HostRegistry, ServerId};
use crate::icons::{Icon, icon};
use crate::sheet;
use crate::style::{self, Typed as _};
use crate::transfer::failure;
use crate::transfer::machine::{
    BringBackContext, BringBackEvent, BringBackMachine, BringBackState, Load, PairingStatus,
    SeedContext, SeedEvent, SeedMachine, SeedState, UseCurrentFilesContext, UseCurrentFilesEvent,
    UseCurrentFilesMachine, UseCurrentFilesState, is_large_transfer, publishing_notice, short_oid,
};
use crate::transfer::runner::{
    RunnerReply, UiEffect, attached, keep_prompt, new_transfer_id, run_effects,
};

pub(crate) const KEY_CONTEXT: &str = "TransferSheet";
/// Around a field of one line, where Enter confirms.
const LINE_CONTEXT: &str = "TransferLine";

gpui::actions!(transfer_sheet, [Confirm, SwitchField]);

/// Registers the keys that close the transfer sheet and go between its
/// fields.
pub(crate) fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("escape", Dismiss, ctx),
            KeyBinding::new("tab", SwitchField, ctx),
            KeyBinding::new("shift-tab", SwitchField, ctx),
        ]);
    }
    let line = format!("{LINE_CONTEXT} > Editor");
    for key in ["enter", "shift-enter"] {
        cx.bind_keys([KeyBinding::new(key, Confirm, Some(line.as_str()))]);
    }
}

/// Events emitted by [`TransferSheet`] to its hosting [`crate::shell::Shell`].
#[derive(Clone, Debug)]
pub(crate) enum TransferSheetEvent {
    Close,
    Toast(String),
    Banner(String),
    LaunchSubmitted(LaunchRequestId),
    /// Opens the copied project on the server.
    OpenRemoteProject {
        server_id: ServerId,
        worktree: WorktreeRef,
    },
    OpenLocalWorktree(WorktreeRef),
    /// User chose **Create a copy on `<host>`…** from `Use current files`.
    StartSeedCopy {
        server_id: ServerId,
        continuation: Option<Box<UseCurrentFilesContext>>,
    },
    /// Seed copy initiated from `Use current files` finished; resume launch.
    SeedFinishedForLaunch {
        worktree: WorktreeRef,
        context: Box<UseCurrentFilesContext>,
    },
}

impl EventEmitter<TransferSheetEvent> for TransferSheet {}

enum ActiveFlow {
    Seed(Box<SeedMachine>),
    UseCurrentFiles(Box<UseCurrentFilesMachine>),
    BringBack(Box<BringBackMachine>),
}

/// Reusable modal sheet hosting any of the three E.3 transfer flows.
pub(crate) struct TransferSheet {
    flow: ActiveFlow,
    local_data_dir: PathBuf,
    cancel_flag: Arc<AtomicBool>,
    focus: FocusHandle,
    /// Shared single-line input (filter / remote destination / branch name).
    primary_input: Entity<Editor>,
    /// Prompt input shown on the `Use current files` preview screen.
    prompt_input: Entity<Editor>,
    /// Whether preview file lists longer than 40 entries are expanded.
    preview_files_expanded: bool,
    _subs: Vec<Subscription>,
    last_primary_mode: PrimaryInputKind,
    /// Whether the fields shown are new, and one is still to get the focus.
    focus_due: bool,
}

/// A sheet's title, what scrolls between, and its buttons, which stay in
/// view.
struct Parts {
    head: AnyElement,
    body: gpui::Div,
    foot: gpui::Div,
}

impl Parts {
    fn new(title: &str, cx: &App) -> Self {
        Self {
            head: sheet::title(title, "", cx).into_any_element(),
            body: div().flex().flex_col().gap(style::r(12.)),
            foot: div(),
        }
    }

    fn body(mut self, child: impl IntoElement) -> Self {
        self.body = self.body.child(child);
        self
    }

    fn bodies(mut self, children: impl IntoIterator<Item = AnyElement>) -> Self {
        self.body = self.body.children(children);
        self
    }

    /// `left` and `right`, the buttons, under why the last try failed.
    fn foot(
        mut self,
        error: Option<&str>,
        left: Option<AnyElement>,
        right: Vec<AnyElement>,
    ) -> Self {
        self.foot = div()
            .debug_selector(|| "transfer-foot".into())
            .flex()
            .flex_col()
            .gap(style::r(12.))
            .children(error.map(why))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .children(left)
                    .child(div().flex_1())
                    .children(right),
            );
        self
    }
}

/// Which way a preview's files go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Going {
    There,
    /// Back, `nothing` new among them if it is set.
    Back {
        nothing: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimaryInputKind {
    None,
    SeedFilter,
    SeedDest,
    LaunchBranch,
    ReturnFilter,
    ReturnBranch,
}

impl PrimaryInputKind {
    fn placeholder(self) -> &'static str {
        match self {
            Self::SeedFilter | Self::ReturnFilter => "Filter projects",
            Self::SeedDest => "~/path",
            Self::LaunchBranch | Self::ReturnBranch => "branch-name",
            Self::None => "",
        }
    }
}

fn input_style() -> EditorStyle {
    EditorStyle {
        font: gpui::font(chasm_ui::tokens::font::mono()),
        ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::CODE)
    }
}

/// The prompt's text: two rows, growing to eight. The padding is the
/// editor's own, so a click anywhere in the box focuses it.
fn prompt_style() -> EditorStyle {
    EditorStyle {
        padding_x: gpui::px(10.),
        padding_top: gpui::px(6.),
        padding_bottom: gpui::px(6.),
        grow_rows: Some((2, 8)),
        ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::UI)
    }
}

/// The border of a field, which shows whether typing goes there.
fn field_border(input: &Entity<Editor>, window: &Window, cx: &App) -> gpui::Rgba {
    match input.read(cx).focus_handle(cx).is_focused(window) {
        true => style::accent(),
        false => style::edge(),
    }
}

/// `field` under its `label`, with what is wrong with it.
fn labelled(label: String, field: gpui::Div, error: Option<&str>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(style::space::S4)
        .child(
            div()
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .child(SharedString::from(label)),
        )
        .child(field)
        .children(error.map(why))
}

/// Why a transfer failed: the sentence, and below it what the program said.
fn why(error: &str) -> gpui::Div {
    let (sentence, said) = failure::parts(error);
    let said = said.map(|said| {
        div()
            .pl(style::r(20.))
            .min_w_0()
            .line_clamp(4)
            .ty(style::ty::CAPTION.mono())
            .text_color(style::faint())
            .child(SharedString::from(said.to_owned()))
    });
    div()
        .flex()
        .flex_col()
        .gap(style::space::S4)
        .child(sheet::inline_error(sentence))
        .children(said)
}

/// A warning that `size`, not compressed yet, may be more than can be sent.
fn too_much(size: u64) -> Option<AnyElement> {
    (size > MAX_TRANSFER_BUNDLE_BYTES).then(|| {
        let text = format!(
            "This may be too much: at most {} compressed can go.",
            bytes(MAX_TRANSFER_BUNDLE_BYTES)
        );
        sheet::inline_warning(&text).into_any_element()
    })
}

/// A single-line text field in the sheet.
fn text_field(input: Entity<Editor>, window: &Window, cx: &App) -> gpui::Div {
    let border = field_border(&input, window, cx);
    div()
        .key_context(LINE_CONTEXT)
        .h(style::r(30.))
        .px(style::r(9.))
        .flex()
        .items_center()
        .rounded(style::radius::R6)
        .border_1()
        .border_color(border)
        .bg(style::bg())
        .child(div().flex_1().min_w_0().child(input))
}

/// A fact about what a transfer moves: its name, then its value, in mono
/// when it is a path, commit or branch.
fn fact(label: &str, value: String, mono: bool, color: gpui::Rgba) -> gpui::Div {
    div()
        .h(style::r(28.))
        .flex()
        .items_center()
        .gap(style::r(12.))
        .px(style::r(11.))
        .border_t_1()
        .border_color(style::border())
        .ty(style::ty::LABEL)
        .child(
            div()
                .flex_none()
                .text_color(style::muted())
                .child(SharedString::from(label.to_owned())),
        )
        .child(
            div().flex_1().min_w_0().flex().justify_end().child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(mono, |d| d.ty(style::ty::CODE))
                    .text_color(color)
                    .child(SharedString::from(value)),
            ),
        )
}

/// The local repositories a flow can pick from, one row each.
fn repo_list(rows: Vec<gpui::Div>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::border())
        .overflow_hidden()
        .children(rows)
        .into_any_element()
}

/// The button that dismisses the sheet, which esc also does.
fn cancel_button(label: &'static str) -> gpui::Stateful<gpui::Div> {
    sheet::button("transfer-cancel", label, sheet::Look::Quiet)
        .child(sheet::kbd("esc", sheet::Look::Quiet))
}

impl TransferSheet {
    pub(crate) fn new_seed(
        ctx: SeedContext,
        local_data_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::build(
            ActiveFlow::Seed(Box::new(SeedMachine::new(ctx))),
            local_data_dir,
            PrimaryInputKind::SeedFilter,
            "",
            "",
            window,
            cx,
        );
        // Typing filters the list straight away.
        window.focus(&this.primary_input.read(cx).focus_handle(cx), cx);
        // The files to use there say which project it is.
        if let ActiveFlow::Seed(m) = &mut this.flow
            && let Some(launch) = &m.ctx.continuation
        {
            let project = launch.local_project.clone();
            let effects = m.apply(SeedEvent::SelectRepo { project });
            this.dispatch(effects, cx);
        }
        this.sync_inputs(cx);
        this
    }

    #[cfg(test)]
    pub(crate) fn suggest_seed_root(&mut self, root: &str, cx: &mut Context<Self>) {
        if let ActiveFlow::Seed(m) = &self.flow {
            let op_gen = m.op_gen;
            let root = Some(root.to_owned());
            self.on_runner_reply(RunnerReply::RemoteRoot { op_gen, root }, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn with_seed(
        &mut self,
        change: impl FnOnce(&mut SeedMachine),
        cx: &mut Context<Self>,
    ) {
        if let ActiveFlow::Seed(m) = &mut self.flow {
            change(m);
        }
        self.sync_inputs(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn with_use_current_files(
        &mut self,
        change: impl FnOnce(&mut UseCurrentFilesMachine),
        cx: &mut Context<Self>,
    ) {
        if let ActiveFlow::UseCurrentFiles(m) = &mut self.flow {
            change(m);
        }
        self.sync_inputs(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn with_bring_back(
        &mut self,
        change: impl FnOnce(&mut BringBackMachine),
        cx: &mut Context<Self>,
    ) {
        if let ActiveFlow::BringBack(m) = &mut self.flow {
            change(m);
        }
        self.sync_inputs(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn primary_text(&self, cx: &gpui::App) -> String {
        self.primary_input.read(cx).text().to_owned()
    }

    pub(crate) fn new_use_current_files(
        ctx: UseCurrentFilesContext,
        local_data_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_prompt = ctx.prompt.clone();
        let (machine, effects) = UseCurrentFilesMachine::new(ctx);
        let mut this = Self::build(
            ActiveFlow::UseCurrentFiles(Box::new(machine)),
            local_data_dir,
            PrimaryInputKind::LaunchBranch,
            "",
            &initial_prompt,
            window,
            cx,
        );
        window.focus(&this.focus, cx);
        this.dispatch(effects, cx);
        this.sync_inputs(cx);
        this
    }

    pub(crate) fn new_bring_back(
        ctx: BringBackContext,
        local_data_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (machine, effects) = BringBackMachine::new(ctx);
        let (initial_kind, initial_primary) = match &machine.state {
            BringBackState::PickingLocalRepo { filter, .. } => {
                (PrimaryInputKind::ReturnFilter, filter.clone())
            }
            BringBackState::Inspecting { branch, .. } => {
                (PrimaryInputKind::ReturnBranch, branch.name.clone())
            }
            _ => (PrimaryInputKind::None, String::new()),
        };
        let mut this = Self::build(
            ActiveFlow::BringBack(Box::new(machine)),
            local_data_dir,
            initial_kind,
            &initial_primary,
            "",
            window,
            cx,
        );
        window.focus(&this.focus, cx);
        this.dispatch(effects, cx);
        this.sync_inputs(cx);
        this
    }

    fn build(
        flow: ActiveFlow,
        local_data_dir: PathBuf,
        initial_kind: PrimaryInputKind,
        initial_primary: &str,
        initial_prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let primary_input = cx.new(|cx| {
            let mut editor = chasm_ui::theme::editor(initial_primary, |_| input_style(), cx);
            editor.set_placeholder(initial_kind.placeholder(), cx);
            editor
        });
        let prompt_input = cx.new(|cx| {
            let mut editor = chasm_ui::theme::editor(initial_prompt, |_| prompt_style(), cx);
            editor.select_range(initial_prompt.len()..initial_prompt.len(), cx);
            editor
        });
        // What the server couldn't answer while it was away.
        let sub_hosts = HostRegistry::try_global(cx).map(|registry| {
            cx.subscribe(&registry, |this, _, change: &HostChange, cx| {
                if let HostChange::Reconnected { host, .. } = change
                    && matches!(host, HostId::Remote(id) if id == this.server_id())
                {
                    this.server_back(cx);
                }
            })
        });
        let sub_primary = cx.subscribe_in(
            &primary_input,
            window,
            |this, editor, event: &EditorEvent, _, cx| {
                if !matches!(event, EditorEvent::Edited) {
                    return;
                }
                let text = editor.read(cx).text().to_owned();
                let effects = match &mut this.flow {
                    ActiveFlow::Seed(m) => match &m.state {
                        SeedState::PickingLocalRepo { .. } => m.apply(SeedEvent::SetFilter(text)),
                        SeedState::Confirming { .. } => m.apply(SeedEvent::SetDestPath(text)),
                        _ => Vec::new(),
                    },
                    ActiveFlow::UseCurrentFiles(m) => {
                        m.apply(UseCurrentFilesEvent::SetBranch(text))
                    }
                    ActiveFlow::BringBack(m) => match &m.state {
                        BringBackState::PickingLocalRepo { .. } => {
                            m.apply(BringBackEvent::SetFilter(text))
                        }
                        _ => m.apply(BringBackEvent::SetBranch(text)),
                    },
                };
                this.dispatch(effects, cx);
                cx.notify();
            },
        );
        let sub_prompt = cx.subscribe_in(
            &prompt_input,
            window,
            |this, editor, event: &EditorEvent, _, cx| {
                if !matches!(event, EditorEvent::Edited) {
                    return;
                }
                let text = editor.read(cx).text().to_owned();
                if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                    let effects = m.apply(UseCurrentFilesEvent::SetPrompt(text));
                    this.dispatch(effects, cx);
                    cx.notify();
                }
            },
        );
        Self {
            flow,
            local_data_dir,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            focus: cx.focus_handle(),
            primary_input,
            prompt_input,
            preview_files_expanded: false,
            _subs: [sub_primary, sub_prompt]
                .into_iter()
                .chain(sub_hosts)
                .collect(),
            last_primary_mode: initial_kind,
            focus_due: true,
        }
    }

    /// Goes to the other of the two fields shown before sending files, the
    /// branch and the prompt, or to the branch from neither.
    fn switch_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ActiveFlow::UseCurrentFiles(m) = &self.flow else {
            return;
        };
        if !matches!(m.state, UseCurrentFilesState::Previewing { .. }) {
            return;
        }
        let branch = self.primary_input.read(cx).focus_handle(cx);
        let to = match branch.is_focused(window) {
            true => self.prompt_input.read(cx).focus_handle(cx),
            false => branch,
        };
        window.focus(&to, cx);
    }

    /// Focuses the field to type in first: the prompt where there is one,
    /// else the one-line field. Without a field the sheet itself has the
    /// focus, for its keys.
    fn focus_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_due {
            return;
        }
        self.focus_due = false;
        let field = match self.last_primary_mode {
            PrimaryInputKind::None => self.focus.clone(),
            PrimaryInputKind::LaunchBranch => self.prompt_input.read(cx).focus_handle(cx),
            _ => self.primary_input.read(cx).focus_handle(cx),
        };
        cx.defer_in(window, move |_, window, cx| window.focus(&field, cx));
    }

    fn sync_inputs(&mut self, cx: &mut Context<Self>) {
        let (kind, want_text) = match &self.flow {
            ActiveFlow::Seed(m) => match &m.state {
                SeedState::PickingLocalRepo { filter } => {
                    (PrimaryInputKind::SeedFilter, filter.clone())
                }
                SeedState::Confirming { dest_path, .. } => {
                    (PrimaryInputKind::SeedDest, dest_path.clone())
                }
                _ => (PrimaryInputKind::None, String::new()),
            },
            ActiveFlow::UseCurrentFiles(m) => match &m.state {
                UseCurrentFilesState::Previewing { branch, .. } if !m.checking_again() => {
                    (PrimaryInputKind::LaunchBranch, branch.name.clone())
                }
                _ => (PrimaryInputKind::None, String::new()),
            },
            ActiveFlow::BringBack(m) => match &m.state {
                BringBackState::PickingLocalRepo { filter, .. } => {
                    (PrimaryInputKind::ReturnFilter, filter.clone())
                }
                BringBackState::Inspecting { branch, .. } => {
                    (PrimaryInputKind::ReturnBranch, branch.name.clone())
                }
                _ => (PrimaryInputKind::None, String::new()),
            },
        };
        if kind != self.last_primary_mode {
            self.last_primary_mode = kind;
            self.focus_due = true;
            if kind != PrimaryInputKind::None {
                let placeholder = kind.placeholder();
                self.primary_input.update(cx, |e, cx| {
                    e.set_text(&want_text, cx);
                    e.set_placeholder(placeholder, cx);
                });
            }
        } else if matches!(
            kind,
            PrimaryInputKind::SeedDest
                | PrimaryInputKind::LaunchBranch
                | PrimaryInputKind::ReturnBranch
        ) && self.primary_input.read(cx).text() != want_text
        {
            self.primary_input
                .update(cx, |e, cx| e.set_text(&want_text, cx));
        }
    }

    fn dispatch(&mut self, effects: Vec<crate::transfer::machine::Effect>, cx: &mut Context<Self>) {
        if effects.is_empty() {
            return;
        }
        let me = cx.weak_entity();
        let data_dir = self.local_data_dir.clone();
        let cancel = self.cancel_flag.clone();
        let immediate = run_effects(effects, &data_dir, me, Self::on_runner_reply, &cancel, cx);
        for ui in immediate {
            self.on_ui_effect(ui, cx);
        }
    }

    fn on_runner_reply(&mut self, reply: RunnerReply, cx: &mut Context<Self>) {
        let effects = match &mut self.flow {
            ActiveFlow::Seed(m) => m.handle_reply(reply),
            ActiveFlow::UseCurrentFiles(m) => m.handle_reply(reply),
            ActiveFlow::BringBack(m) => m.handle_reply(reply),
        };
        self.sync_inputs(cx);
        self.dispatch(effects, cx);
        if matches!(&self.flow, ActiveFlow::UseCurrentFiles(m) if m.sends_again()) {
            self.confirm(cx);
        }
        cx.notify();
    }

    fn on_ui_effect(&mut self, effect: UiEffect, cx: &mut Context<Self>) {
        match effect {
            UiEffect::Reply(reply) => self.on_runner_reply(*reply, cx),
            UiEffect::Toast(text) => cx.emit(TransferSheetEvent::Toast(text)),
            UiEffect::Banner(text) => cx.emit(TransferSheetEvent::Banner(text)),
            UiEffect::LaunchSubmitted(id) => cx.emit(TransferSheetEvent::LaunchSubmitted(id)),
            UiEffect::OpenRemoteProject {
                server_id,
                worktree,
            } => cx.emit(TransferSheetEvent::OpenRemoteProject {
                server_id,
                worktree,
            }),
            UiEffect::SeedFinishedForLaunch { worktree, context } => {
                cx.emit(TransferSheetEvent::SeedFinishedForLaunch { worktree, context })
            }
            UiEffect::OpenLocalWorktree(wt) => cx.emit(TransferSheetEvent::OpenLocalWorktree(wt)),
            UiEffect::Close => cx.emit(TransferSheetEvent::Close),
        }
    }

    fn server_id(&self) -> &ServerId {
        match &self.flow {
            ActiveFlow::Seed(m) => &m.ctx.server_id,
            ActiveFlow::UseCurrentFiles(m) => &m.ctx.server_id,
            ActiveFlow::BringBack(m) => &m.ctx.server_id,
        }
    }

    /// The server is connected again: asks what it didn't answer.
    fn server_back(&mut self, cx: &mut Context<Self>) {
        let effects = match &mut self.flow {
            ActiveFlow::Seed(m) => m.server_back(),
            ActiveFlow::UseCurrentFiles(m) => m.server_back(),
            ActiveFlow::BringBack(m) => m.server_back(),
        };
        self.sync_inputs(cx);
        self.dispatch(effects, cx);
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        // What was typed goes back to the chat the sheet was opened from.
        if let ActiveFlow::UseCurrentFiles(m) = &self.flow
            && let Some(session) = m.ctx.origin_session
        {
            keep_prompt(&HostId::Local, session, &m.ctx.prompt, cx);
        }
        let effects = match &mut self.flow {
            ActiveFlow::Seed(m) => m.apply(SeedEvent::Cancel),
            ActiveFlow::UseCurrentFiles(m) => m.apply(UseCurrentFilesEvent::Cancel),
            ActiveFlow::BringBack(m) => m.apply(BringBackEvent::Cancel),
        };
        self.dispatch(effects, cx);
    }

    /// Does what the sheet's main button does if that can be pressed, or
    /// chooses the only project the filter leaves.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        let only = |projects: Vec<&super::LocalGitProject>| match projects[..] {
            [one] => Some(one.project.clone()),
            _ => None,
        };
        let transfer_id = new_transfer_id();
        // A file still being read as the sheet opened is in the draft by now.
        if let ActiveFlow::UseCurrentFiles(m) = &mut self.flow
            && let Some(session) = m.ctx.origin_session
        {
            m.ctx.attachments = attached(session, cx);
        }
        let effects = match &mut self.flow {
            ActiveFlow::Seed(m) => match &m.state {
                SeedState::PickingLocalRepo { .. } => match only(m.filtered_projects()) {
                    Some(project) => m.apply(SeedEvent::SelectRepo { project }),
                    None => return,
                },
                _ if m.can_confirm() => m.apply(SeedEvent::Confirm { transfer_id }),
                _ => return,
            },
            ActiveFlow::UseCurrentFiles(m) if m.can_send() => m.apply(UseCurrentFilesEvent::Send {
                transfer_id,
                request_id: LaunchRequestId(chasm_client::new_action_id()),
            }),
            ActiveFlow::UseCurrentFiles(_) => return,
            ActiveFlow::BringBack(m) => match &m.state {
                BringBackState::PickingLocalRepo {
                    pairings_loading: false,
                    ..
                } => match only(m.filtered_projects()) {
                    Some(project) => m.apply(BringBackEvent::SelectLocalRepo { project }),
                    None => return,
                },
                _ if m.can_confirm() => m.apply(BringBackEvent::Confirm { transfer_id }),
                _ => return,
            },
        };
        self.sync_inputs(cx);
        self.dispatch(effects, cx);
        cx.notify();
    }

    fn cancel_action(&self, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        cancel_button(label)
            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
            .into_any_element()
    }

    fn render_seed(&self, m: &SeedMachine, window: &Window, cx: &mut Context<Self>) -> Parts {
        let host = m.ctx.host_name.clone();
        match &m.state {
            SeedState::PickingLocalRepo { .. } => {
                let projects = m.filtered_projects();
                let rows: Vec<_> = projects
                    .into_iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let pid = p.project.clone();
                        let name = p.name.clone();
                        let root = p.main_root.clone();
                        div().child(
                            div()
                                .id(("transfer-seed-repo", i))
                                .h(style::r(32.))
                                .flex()
                                .items_center()
                                .gap(style::r(8.))
                                .px(style::r(11.))
                                .when(i > 0, |d| d.border_t_1())
                                .border_color(style::border())
                                .cursor_pointer()
                                .hover(|s| s.bg(style::hover()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let ActiveFlow::Seed(m) = &mut this.flow {
                                        let effects = m.apply(SeedEvent::SelectRepo {
                                            project: pid.clone(),
                                        });
                                        this.sync_inputs(cx);
                                        this.dispatch(effects, cx);
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    icon(Icon::Repo, style::icon::I13)
                                        .flex_none()
                                        .text_color(style::muted()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .ty(style::ty::LABEL)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(style::strong())
                                        .child(SharedString::from(name)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .ty(style::ty::CAPTION.mono())
                                        .text_color(style::faint())
                                        .child(SharedString::from(root)),
                                ),
                        )
                    })
                    .collect();
                let body = if rows.is_empty() {
                    sheet::note(
                        "No matching local Git projects in this profile.",
                        style::muted(),
                    )
                    .into_any_element()
                } else {
                    repo_list(rows)
                };
                let here = crate::hosts::local_name_in_text();
                Parts::new(&format!("Copy from {here} to {host}"), cx)
                    .body(sheet::note(
                        &format!(
                            "Choose a local Git project to copy to {host}. Local edits and chat history stay on {here}."
                        ),
                        style::muted(),
                    ))
                    .body(text_field(self.primary_input.clone(), window, cx))
                    .body(body)
                    .foot(None, None, vec![self.cancel_action("Cancel", cx)])
            }
            SeedState::Confirming {
                repo,
                dest_error,
                dest_note,
                preview,
                repo_bytes,
                error,
                ..
            } => {
                let preview_block = match preview {
                    Load::Loading => sheet::checking("Inspecting repository size…", cx),
                    Load::Ready(p) => {
                        let shown_bytes = repo_bytes.unwrap_or(p.total_bytes);
                        let large = is_large_transfer(shown_bytes);
                        let heading = if large {
                            format!(
                                "Initial transfer size: ~{} (large repository)",
                                bytes(shown_bytes)
                            )
                        } else if repo_bytes.is_some() {
                            format!("Main branch history (~{})", bytes(shown_bytes))
                        } else {
                            "Main branch history (measuring size…)".to_owned()
                        };
                        let rows = vec![
                            fact("Source path", repo.main_root.clone(), true, style::text2()),
                            fact(
                                "HEAD commit",
                                short_oid(&p.token.head).to_owned(),
                                true,
                                style::text2(),
                            ),
                            fact(
                                "Copied history",
                                repo.main_branch
                                    .clone()
                                    .unwrap_or_else(|| "main".to_owned()),
                                true,
                                style::text2(),
                            ),
                        ];
                        sheet::block(
                            if large { Icon::Warn } else { Icon::Check },
                            heading,
                            if large { style::wait() } else { style::text() },
                            rows,
                        )
                    }
                    Load::Failed(e) => why(e).into_any_element(),
                };
                let back = sheet::button("transfer-back", "Back", sheet::Look::Quiet).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let ActiveFlow::Seed(m) = &mut this.flow {
                            let effects = m.apply(SeedEvent::BackToPicker);
                            this.sync_inputs(cx);
                            this.dispatch(effects, cx);
                            cx.notify();
                        }
                    }),
                );
                let label = format!("Copy to {host}");
                let copy = match m.can_confirm() {
                    true => sheet::button("transfer-confirm-seed", label, sheet::Look::Plain)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    false => sheet::button_off("transfer-confirm-seed", label, sheet::Look::Plain),
                };
                Parts::new(&format!("Copy {} to {host}", repo.name), cx)
                    .body(sheet::note(
                        &format!(
                            "Copies the main branch and its history into a new folder on the server. Local edits and chat history remain on {}.",
                            crate::hosts::local_name_in_text()
                        ),
                        style::muted(),
                    ))
                    .body(
                        labelled(
                            format!("Destination folder on {host}"),
                            text_field(self.primary_input.clone(), window, cx),
                            dest_error.as_deref(),
                        )
                        .children(
                            dest_note
                                .as_deref()
                                .map(|note| sheet::note(note, style::wait())),
                        ),
                    )
                    .body(preview_block)
                    .bodies(repo_bytes.and_then(too_much))
                    .foot(
                        error.as_deref(),
                        // With files to use there, no other project will do.
                        (m.ctx.continuation.is_none()).then(|| back.into_any_element()),
                        vec![self.cancel_action("Cancel", cx), copy.into_any_element()],
                    )
            }
            SeedState::Running { phase, .. } => {
                let stage = phase.stage();
                let label = if let Some((bytes_sent, total_bytes)) = phase.progress() {
                    format!(
                        "{} ({} / {})",
                        stage.label(&host),
                        bytes(bytes_sent),
                        bytes(total_bytes)
                    )
                } else {
                    stage.label(&host)
                };
                Parts::new(&format!("Copying to {host}"), cx)
                    .body(sheet::checking(&label, cx))
                    .foot(None, None, vec![self.cancel_action("Cancel", cx)])
            }
            SeedState::Failed { error, .. } => {
                let retry = |this: &mut Self, _: &_, _: &mut _, cx: &mut Context<Self>| {
                    if let ActiveFlow::Seed(m) = &mut this.flow {
                        let effects = m.apply(SeedEvent::Retry);
                        this.sync_inputs(cx);
                        this.dispatch(effects, cx);
                        cx.notify();
                    }
                };
                let again = sheet::button("transfer-retry", "Try again", sheet::Look::Plain)
                    .on_click(cx.listener(retry));
                Parts::new(&format!("Copy to {host} isn't finished"), cx)
                    .body(sheet::note(
                        &format!("The project is on {host}, but the last step failed."),
                        style::muted(),
                    ))
                    .foot(
                        Some(error),
                        None,
                        vec![self.cancel_action("Close", cx), again.into_any_element()],
                    )
            }
            SeedState::Done { dest_path, .. } => Parts::new(&format!("Copied to {host}"), cx)
                .body(sheet::note(dest_path, style::muted())),
        }
    }

    /// The rows of `files`, the first of them until all are asked for, and
    /// `omitted`, how many the preview left out.
    fn file_rows(
        &self,
        id: &'static str,
        files: &[TransferFileEntry],
        omitted: u64,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Div> {
        const SHOWN: usize = 40;
        let expanded = self.preview_files_expanded;
        let limit = if expanded { files.len() } else { SHOWN };
        let mut rows: Vec<_> = (files.iter().take(limit))
            .map(|f| {
                let color = if f.sensitive {
                    style::wait()
                } else if f.status == 'D' {
                    style::fail()
                } else if f.untracked || f.status == 'A' {
                    style::run()
                } else {
                    style::text2()
                };
                let detail = match (f.status, f.untracked) {
                    ('D', _) => "deleted".to_owned(),
                    (_, true) => format!("new · {}", bytes(f.size_bytes)),
                    _ => bytes(f.size_bytes),
                };
                sheet::line(&f.status.to_string(), color, f.path.clone(), detail)
            })
            .collect();
        let row = || {
            div()
                .px(style::r(11.))
                .py(style::r(7.))
                .border_t_1()
                .border_color(style::border())
                .ty(style::ty::LABEL)
        };
        if files.len() > SHOWN {
            let label = match expanded {
                true => "Show fewer".to_owned(),
                false => format!("Show all {}", files.len()),
            };
            rows.push(
                div().child(
                    row()
                        .id(id)
                        .text_color(style::accent())
                        .cursor_pointer()
                        .hover(|s| s.bg(style::hover()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.preview_files_expanded = !this.preview_files_expanded;
                            cx.notify();
                        }))
                        .child(SharedString::from(label)),
                ),
            );
        }
        if omitted > 0 {
            let more = row().text_color(style::muted());
            rows.push(more.child(SharedString::from(format!("{omitted} more aren't listed"))));
        }
        rows
    }

    /// What goes: the commits that come back, the uncommitted files, and
    /// what to know about them.
    fn render_files(
        &self,
        preview: &TransferPreview,
        going: Going,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let count = |n: u64, one: &str, many: &str| {
            crate::fmt::plural(usize::try_from(n).unwrap_or(usize::MAX), one, many)
        };
        let files_of = |files: &[TransferFileEntry], omitted: u64| files.len() as u64 + omitted;
        let mut out = Vec::new();
        let committed = preview.committed.as_ref();
        let hidden = going == Going::Back { nothing: true };
        if let Some(c) = committed.filter(|c| c.commits > 0 && !hidden) {
            let heading = format!(
                "{} · {}",
                count(c.commits, "commit", "commits"),
                count(files_of(&c.files, c.omitted_files), "file", "files")
            );
            let rows = self.file_rows("transfer-commit-files", &c.files, c.omitted_files, cx);
            out.push(sheet::block(Icon::Branch, heading, style::text(), rows));
        }
        let uncommitted = files_of(&preview.files, preview.omitted_files);
        if uncommitted > 0 {
            let heading = format!(
                "{} · {}",
                count(uncommitted, "uncommitted file", "uncommitted files"),
                bytes(preview.total_bytes)
            );
            let rows = self.file_rows(
                "transfer-uncommitted-files",
                &preview.files,
                preview.omitted_files,
                cx,
            );
            out.push(sheet::block(Icon::File, heading, style::text(), rows));
        }
        if matches!(going, Going::Back { nothing: false })
            && committed.is_some_and(|c| c.sent_files)
        {
            let text = "One commit holds the files that weren't committed when you sent them.";
            out.push(sheet::note(text, style::muted()).into_any_element());
        }
        let mut note = |text: String| {
            out.push(sheet::note(&text, style::muted()).into_any_element());
        };
        let head = short_oid(&preview.token.head);
        let commits = committed.is_some_and(|c| c.commits > 0);
        match (going, uncommitted) {
            (Going::There, 0) if commits => {}
            (Going::There, 0) if preview.token.mode == (TransferMode::CommittedOnly {}) => {
                note(format!("Sends commit {head}."))
            }
            (Going::There, 0) => note(format!("No uncommitted files. Sends commit {head}.")),
            (Going::Back { nothing: true }, _) => note("No changes to bring back.".to_owned()),
            (Going::Back { .. }, _) if committed.is_none() => {
                note(format!("Brings the commits up to {head}."))
            }
            _ => {}
        }
        if preview.ignored_count > 0 {
            let ignored = count(preview.ignored_count, "ignored file", "ignored files");
            let stays = if preview.ignored_count == 1 {
                "stays"
            } else {
                "stay"
            };
            note(format!("{ignored} {stays} behind."));
        }
        let secrets = (committed.iter().flat_map(|c| &c.files))
            .filter(|f| f.sensitive && f.status != 'D')
            .map(|f| &f.path)
            .chain(&preview.sensitive_paths)
            .collect::<std::collections::BTreeSet<_>>();
        if !secrets.is_empty() {
            let paths: Vec<_> = secrets.into_iter().map(String::as_str).collect();
            let text = format!("May hold secrets: {}", paths.join(", "));
            out.push(sheet::inline_warning(&text).into_any_element());
        }
        out.extend(too_much(preview.total_bytes));
        if going == Going::There {
            let notice = publishing_notice(preview.unpushed);
            out.extend(notice.map(|n| sheet::note(&n, style::muted()).into_any_element()));
        }
        out
    }

    fn render_use_current_files(
        &self,
        m: &UseCurrentFilesMachine,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Parts {
        let host = m.ctx.host_name.clone();
        let server_id = m.ctx.server_id.clone();
        match &m.state {
            UseCurrentFilesState::ResolvingPairing { status, error } => {
                let body = match status {
                    PairingStatus::Loading => {
                        sheet::checking(&format!("Checking repositories on {host}…"), cx)
                    }
                    PairingStatus::Suggestions { items, ambiguous } => {
                        let heading = if *ambiguous {
                            format!("Multiple matching checkouts on {host} — choose one")
                        } else {
                            format!("Confirm matching checkout on {host}")
                        };
                        let rows = items
                            .iter()
                            .enumerate()
                            .map(|(i, item)| {
                                let pid = item.project_id.clone();
                                let root = item.root.clone();
                                div().child(
                                    div()
                                        .id(("transfer-pair-candidate", i))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(style::r(8.))
                                        .px(style::r(11.))
                                        .py(style::r(8.))
                                        .border_t_1()
                                        .border_color(style::border())
                                        .cursor_pointer()
                                        .hover(|s| s.bg(style::hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                                                let effects = m.apply(
                                                    UseCurrentFilesEvent::ConfirmSuggestion {
                                                        project: pid.clone(),
                                                        root: root.clone(),
                                                    },
                                                );
                                                this.dispatch(effects, cx);
                                                cx.notify();
                                            }
                                        }))
                                        .child(
                                            div()
                                                .ty(style::ty::CAPTION.mono())
                                                .text_color(style::text())
                                                .child(SharedString::from(item.root.clone())),
                                        )
                                        .child(
                                            div()
                                                .ty(style::ty::CAPTION)
                                                .text_color(style::accent())
                                                .child("Use this checkout"),
                                        ),
                                )
                            })
                            .collect();
                        sheet::block(Icon::Repo, heading, style::text(), rows)
                    }
                    PairingStatus::NoMatch => {
                        let continuation = Box::new(m.ctx.clone());
                        div()
                            .flex()
                            .flex_col()
                            .gap(style::r(10.))
                            .child(sheet::note(
                                &format!(
                                    "No matching checkout for {} was found on {host}.",
                                    m.ctx.local_project_name
                                ),
                                style::muted(),
                            ))
                            .child(
                                div().flex().child(
                                    sheet::button(
                                        "transfer-create-copy",
                                        format!("Create a copy on {host}…"),
                                        sheet::Look::Plain,
                                    )
                                    .on_click(cx.listener(
                                        move |_, _, _, cx| {
                                            cx.emit(TransferSheetEvent::StartSeedCopy {
                                                server_id: server_id.clone(),
                                                continuation: Some(continuation.clone()),
                                            });
                                        },
                                    )),
                                ),
                            )
                            .into_any_element()
                    }
                };
                Parts::new(&format!("Use current files on {host}"), cx)
                    .body(body)
                    .foot(
                        error.as_deref(),
                        None,
                        vec![self.cancel_action("Cancel", cx)],
                    )
            }
            UseCurrentFilesState::Previewing { .. } if m.checking_again() => {
                Parts::new(&format!("Sending files to {host}"), cx)
                    .body(sheet::checking("Looking at the files…", cx))
                    .foot(None, None, vec![self.cancel_action("Cancel", cx)])
            }
            UseCurrentFilesState::Previewing {
                dest_root,
                mode,
                preview,
                branch,
                trust_setup,
                stale_error,
                error,
                ..
            } => {
                let committed_only = matches!(mode, TransferMode::CommittedOnly {});
                let trust_setup = *trust_setup;
                let files = match preview {
                    Load::Loading => vec![sheet::checking("Looking at the files…", cx)],
                    Load::Ready(p) => self.render_files(p, Going::There, cx),
                    Load::Failed(e) => vec![why(e).into_any_element()],
                };
                let prompt = div()
                    .debug_selector(|| "transfer-prompt".into())
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(field_border(&self.prompt_input, window, cx))
                    .bg(style::bg())
                    .child(self.prompt_input.clone());
                let with: Vec<_> = m.ctx.attachments.iter().map(Attachment::label).collect();
                let with = (!with.is_empty()).then(|| with.join(", "));
                let only = sheet::checkbox(
                    "transfer-committed-only",
                    "Committed files only",
                    None,
                    committed_only,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                        this.preview_files_expanded = false;
                        let toggle = UseCurrentFilesEvent::ToggleCommittedOnly(!committed_only);
                        let effects = m.apply(toggle);
                        this.dispatch(effects, cx);
                        cx.notify();
                    }
                }));
                let setup = sheet::checkbox(
                    "transfer-trust-setup",
                    "Run the project's setup hooks",
                    None,
                    trust_setup,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                        let toggle = UseCurrentFilesEvent::ToggleTrustSetup(!trust_setup);
                        let effects = m.apply(toggle);
                        this.dispatch(effects, cx);
                        cx.notify();
                    }
                }));
                let refresh = sheet::button("transfer-refresh", "Refresh", sheet::Look::Quiet)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                            let effects = m.apply(UseCurrentFilesEvent::RefreshPreview);
                            this.dispatch(effects, cx);
                            cx.notify();
                        }
                    }));
                let label = format!("Send to {host}");
                let send = match m.can_send() {
                    true => sheet::button("transfer-send", label, sheet::Look::Plain)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    false => sheet::button_off("transfer-send", label, sheet::Look::Plain),
                };
                Parts::new(&format!("Use current files on {host}"), cx)
                    .body(sheet::note(
                        &format!(
                            "Starts an agent on a copy of {} in {dest_root}.",
                            m.ctx.local_project_name
                        ),
                        style::muted(),
                    ))
                    .bodies((stale_error.as_deref()).map(|e| why(e).into_any_element()))
                    .body(labelled("Prompt".to_owned(), prompt, None).children(
                        with.map(|names| {
                            sheet::note(&format!("Attached: {names}"), style::muted())
                        }),
                    ))
                    .body(labelled(
                        "New branch".to_owned(),
                        text_field(self.primary_input.clone(), window, cx),
                        branch.why_not(),
                    ))
                    .body(only)
                    .body(setup)
                    .bodies(files)
                    .foot(
                        error.as_deref(),
                        Some(refresh.into_any_element()),
                        vec![self.cancel_action("Cancel", cx), send.into_any_element()],
                    )
            }
            UseCurrentFilesState::Sending { phase, .. } => {
                let stage = phase.stage();
                let label = if let Some((bytes_sent, total_bytes)) = phase.progress() {
                    format!(
                        "{} ({} / {})",
                        stage.label(&host),
                        bytes(bytes_sent),
                        bytes(total_bytes)
                    )
                } else {
                    stage.label(&host)
                };
                Parts::new(&format!("Sending files to {host}"), cx)
                    .body(sheet::checking(&label, cx))
                    .foot(None, None, vec![self.cancel_action("Cancel", cx)])
            }
            UseCurrentFilesState::HandedOff { .. } => {
                Parts::new(&format!("Use current files on {host}"), cx)
                    .body(sheet::checking(&format!("Launching agent on {host}…"), cx))
            }
        }
    }

    fn render_bring_back(
        &self,
        m: &BringBackMachine,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Parts {
        let host = m.ctx.host_name.clone();
        match &m.state {
            BringBackState::PickingLocalRepo {
                pairings_loading,
                error,
                ..
            } => {
                let projects = m.filtered_projects();
                let body = if *pairings_loading {
                    sheet::checking("Checking confirmed repository pairings…", cx)
                } else if projects.is_empty() {
                    sheet::note(
                        "No matching local Git projects in this profile.",
                        style::muted(),
                    )
                    .into_any_element()
                } else {
                    let rows: Vec<_> = projects
                        .into_iter()
                        .enumerate()
                        .map(|(i, p)| {
                            let pid = p.project.clone();
                            let name = p.name.clone();
                            let root = p.main_root.clone();
                            div().child(
                                div()
                                    .id(("transfer-bring-back-repo", i))
                                    .h(style::r(32.))
                                    .flex()
                                    .items_center()
                                    .gap(style::r(8.))
                                    .px(style::r(11.))
                                    .when(i > 0, |d| d.border_t_1())
                                    .border_color(style::border())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(style::hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let ActiveFlow::BringBack(m) = &mut this.flow {
                                            this.preview_files_expanded = false;
                                            let effects =
                                                m.apply(BringBackEvent::SelectLocalRepo {
                                                    project: pid.clone(),
                                                });
                                            this.sync_inputs(cx);
                                            this.dispatch(effects, cx);
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        icon(Icon::Repo, style::icon::I13)
                                            .flex_none()
                                            .text_color(style::muted()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .ty(style::ty::LABEL)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(style::strong())
                                            .child(SharedString::from(name)),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .ty(style::ty::CAPTION.mono())
                                            .text_color(style::faint())
                                            .child(SharedString::from(root)),
                                    ),
                            )
                        })
                        .collect();
                    repo_list(rows)
                };
                let filter = (!*pairings_loading)
                    .then(|| text_field(self.primary_input.clone(), window, cx).into_any_element());
                Parts::new("Bring changes back", cx)
                    .body(sheet::note(
                        "Choose the local project they belong to.",
                        style::muted(),
                    ))
                    .bodies(filter)
                    .body(body)
                    .foot(
                        error.as_deref(),
                        None,
                        vec![self.cancel_action("Cancel", cx)],
                    )
            }
            BringBackState::Inspecting {
                mode,
                preview,
                branch,
                error,
                ..
            } => {
                let include = matches!(mode, TransferMode::WorkingTree {});
                let toggle = m.had_uncommitted || m.ctx.remote_agent_working || !include;
                let files = match preview {
                    Load::Loading => vec![sheet::checking("Looking at the changes…", cx)],
                    Load::Ready(p) => {
                        let nothing = m.nothing_new(p);
                        self.render_files(p, Going::Back { nothing }, cx)
                    }
                    Load::Failed(e) => vec![why(e).into_any_element()],
                };
                let working = m.ctx.remote_agent_working.then(|| {
                    sheet::inline_warning(
                        "An agent is still working there, so uncommitted files may be half done.",
                    )
                    .into_any_element()
                });
                let uncommitted = toggle.then(|| {
                    sheet::checkbox(
                        "transfer-include-uncommitted",
                        "Include uncommitted files",
                        None,
                        include,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let ActiveFlow::BringBack(m) = &mut this.flow {
                            let toggle = BringBackEvent::ToggleIncludeUncommitted(!include);
                            let effects = m.apply(toggle);
                            this.dispatch(effects, cx);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
                });
                let label = "Create worktree";
                let create = match m.can_confirm() {
                    true => sheet::button("transfer-bring-back", label, sheet::Look::Plain)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    false => sheet::button_off("transfer-bring-back", label, sheet::Look::Plain),
                };
                Parts::new("Bring changes back", cx)
                    .body(sheet::note(
                        &format!(
                            "Puts them in a new worktree of {} on {}.",
                            m.ctx.local_project_name,
                            crate::hosts::local_name_in_text()
                        ),
                        style::muted(),
                    ))
                    .bodies(working)
                    .body(labelled(
                        "New branch".to_owned(),
                        text_field(self.primary_input.clone(), window, cx),
                        branch.why_not(),
                    ))
                    .bodies(uncommitted)
                    .bodies(files)
                    .foot(
                        error.as_deref(),
                        None,
                        vec![self.cancel_action("Cancel", cx), create.into_any_element()],
                    )
            }
            BringBackState::Returning { phase, .. } => {
                let stage = phase.stage();
                let label = if let Some((bytes_received, total_bytes)) = phase.progress() {
                    format!(
                        "{} ({} / {})",
                        stage.label(&host),
                        bytes(bytes_received),
                        bytes(total_bytes)
                    )
                } else {
                    stage.label(&host)
                };
                Parts::new("Bringing changes back", cx)
                    .body(sheet::checking(&label, cx))
                    .foot(None, None, vec![self.cancel_action("Cancel", cx)])
            }
            BringBackState::Done { branch, .. } => {
                Parts::new(&format!("Worktree ready: {branch}"), cx)
            }
        }
    }
}

impl Focusable for TransferSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TransferSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focus_field(window, cx);
        let parts = match &self.flow {
            ActiveFlow::Seed(m) => self.render_seed(m, window, cx),
            ActiveFlow::UseCurrentFiles(m) => self.render_use_current_files(m, window, cx),
            ActiveFlow::BringBack(m) => self.render_bring_back(m, window, cx),
        };
        // A press beside the panel cancels; one on it doesn't.
        let held = |part: AnyElement| {
            div()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(part)
        };
        let head = held(parts.head);
        let body = held(parts.body.into_any_element());
        let foot = held(parts.foot.into_any_element());
        sheet::sheet(KEY_CONTEXT, &self.focus, window, head, body, foot)
            .children(maybe_target(|| "transfer-sheet"))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.cancel(cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
            .on_action(
                cx.listener(|this, _: &SwitchField, window, cx| this.switch_field(window, cx)),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel(cx)),
            )
    }
}
