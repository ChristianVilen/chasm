//! GPUI modal sheets for optional file transfers (Plan E.3):
//! - **Copy from This Mac…** (`SeedMachine`)
//! - **Use current files** (`UseCurrentFilesMachine`)
//! - **Bring changes back…** (`BringBackMachine`)

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_protocol::{
    LaunchRequestId, MAX_TRANSFER_BUNDLE_BYTES, TransferMode, TransferPreview, WorktreeRef,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    SharedString, Subscription, Window, div, prelude::*,
};

use crate::chooser::Dismiss;
use crate::dev_control::maybe_target;
use crate::hosts::ServerId;
use crate::icons::{Icon, icon};
use crate::sheet;
use crate::style::{self, Typed as _};
use crate::transfer::machine::{
    BringBackContext, BringBackEvent, BringBackMachine, BringBackState, Load, PUBLISHING_NOTICE,
    PairingStatus, SeedContext, SeedEvent, SeedMachine, SeedStage, SeedState,
    UseCurrentFilesContext, UseCurrentFilesEvent, UseCurrentFilesMachine, UseCurrentFilesState,
    format_bytes, is_large_transfer, short_oid,
};
use crate::transfer::runner::{RunnerReply, UiEffect, new_transfer_id, run_effects};

pub(crate) const KEY_CONTEXT: &str = "TransferSheet";

/// Registers Escape dismissal bindings for the transfer sheet and its editors.
pub(crate) fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([KeyBinding::new("escape", Dismiss, ctx)]);
    }
}

/// Events emitted by [`TransferSheet`] to its hosting [`crate::shell::Shell`].
#[derive(Clone, Debug)]
pub(crate) enum TransferSheetEvent {
    Close,
    Toast(String),
    Banner(String),
    LaunchSubmitted(LaunchRequestId),
    OpenRemoteProject {
        server_id: ServerId,
    },
    OpenLocalWorktree(WorktreeRef),
    /// User chose **Create a copy on `<host>`…** from `Use current files`.
    StartSeedCopy {
        server_id: ServerId,
        continuation: Option<Box<UseCurrentFilesContext>>,
    },
    /// Seed copy initiated from `Use current files` finished; resume launch.
    SeedFinishedForLaunch {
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
    _input_subs: Vec<Subscription>,
    last_primary_mode: PrimaryInputKind,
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

fn input_style() -> EditorStyle {
    EditorStyle {
        font_size: style::ty::CODE.design_size(),
        line_height: style::ty::CODE.design_line(),
        ..EditorStyle::default()
    }
}

fn prompt_style() -> EditorStyle {
    EditorStyle {
        font_size: style::ty::UI.design_size(),
        line_height: style::ty::UI.design_line(),
        ..EditorStyle::default()
    }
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
        window.focus(&this.focus, cx);
        this.sync_inputs(cx);
        this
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
                (PrimaryInputKind::ReturnBranch, branch.clone())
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
        let primary_input =
            cx.new(|cx| chasm_ui::theme::editor(initial_primary, |_| input_style(), cx));
        let prompt_input =
            cx.new(|cx| chasm_ui::theme::editor(initial_prompt, |_| prompt_style(), cx));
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
            _input_subs: vec![sub_primary, sub_prompt],
            last_primary_mode: initial_kind,
        }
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
                UseCurrentFilesState::Previewing { branch, .. } => {
                    (PrimaryInputKind::LaunchBranch, branch.clone())
                }
                _ => (PrimaryInputKind::None, String::new()),
            },
            ActiveFlow::BringBack(m) => match &m.state {
                BringBackState::PickingLocalRepo { filter, .. } => {
                    (PrimaryInputKind::ReturnFilter, filter.clone())
                }
                BringBackState::Inspecting { branch, .. } => {
                    (PrimaryInputKind::ReturnBranch, branch.clone())
                }
                _ => (PrimaryInputKind::None, String::new()),
            },
        };
        if kind != self.last_primary_mode {
            self.last_primary_mode = kind;
            if kind != PrimaryInputKind::None {
                self.primary_input
                    .update(cx, |e, cx| e.set_text(&want_text, cx));
            }
        } else if matches!(
            kind,
            PrimaryInputKind::LaunchBranch | PrimaryInputKind::ReturnBranch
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
            ActiveFlow::Seed(m) => match reply {
                RunnerReply::Preview { op_gen, result } => {
                    m.apply(SeedEvent::PreviewReady { op_gen, result })
                }
                RunnerReply::RepoSize { op_gen, bytes } => {
                    m.apply(SeedEvent::RepoSizeReady { op_gen, bytes })
                }
                RunnerReply::PairingConfirmed { op_gen, result } => match &m.state {
                    SeedState::Running {
                        stage: SeedStage::ConfirmingLocalPairing,
                        ..
                    } => m.apply(SeedEvent::LocalPairingConfirmed { op_gen, result }),
                    _ => m.apply(SeedEvent::RemotePairingConfirmed { op_gen, result }),
                },
                RunnerReply::Prepared { op_gen, result } => {
                    m.apply(SeedEvent::BundlePrepared { op_gen, result })
                }
                RunnerReply::Updated { op_gen, result } => match &m.state {
                    SeedState::Running {
                        stage: SeedStage::StagingRemote,
                        ..
                    } => m.apply(SeedEvent::StageBegan {
                        op_gen,
                        result: result.map(|_| ()),
                    }),
                    SeedState::Running {
                        stage: SeedStage::Importing,
                        ..
                    } => m.apply(SeedEvent::Imported { op_gen, result }),
                    SeedState::Running {
                        stage: SeedStage::Finalizing,
                        ..
                    } => m.apply(SeedEvent::Finalized {
                        op_gen,
                        result: result.map(|_| ()),
                    }),
                    _ => Vec::new(),
                },
                RunnerReply::BundleProgress { op_gen, bytes } => {
                    m.apply(SeedEvent::UploadProgress { op_gen, bytes })
                }
                RunnerReply::BundleFinished { op_gen, result } => {
                    m.apply(SeedEvent::UploadFinished { op_gen, result })
                }
                _ => Vec::new(),
            },
            ActiveFlow::UseCurrentFiles(m) => match reply {
                RunnerReply::Pairings { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::PairingsLoaded { op_gen, result })
                }
                RunnerReply::Suggestions { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::SuggestionsLoaded { op_gen, result })
                }
                RunnerReply::PairingConfirmed { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::PairingConfirmed { op_gen, result })
                }
                RunnerReply::Preview { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::PreviewReady { op_gen, result })
                }
                RunnerReply::Branches { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::RemoteBranchesReady { op_gen, result })
                }
                RunnerReply::CandidateCommits { op_gen, candidates } => {
                    m.apply(UseCurrentFilesEvent::CandidateCommitsReady { op_gen, candidates })
                }
                RunnerReply::CommonCommits { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::CommonCommitsReady { op_gen, result })
                }
                RunnerReply::Prepared { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::BundlePrepared { op_gen, result })
                }
                RunnerReply::Updated { op_gen, result } => match &m.state {
                    UseCurrentFilesState::Sending {
                        stage: crate::transfer::machine::SendStage::StagingRemote,
                        ..
                    } => m.apply(UseCurrentFilesEvent::StageBegan {
                        op_gen,
                        result: result.map(|_| ()),
                    }),
                    UseCurrentFilesState::Sending {
                        stage: crate::transfer::machine::SendStage::Importing,
                        ..
                    } => m.apply(UseCurrentFilesEvent::Imported {
                        op_gen,
                        result: result.map(|_| ()),
                    }),
                    _ => Vec::new(),
                },
                RunnerReply::BundleProgress { op_gen, bytes } => {
                    m.apply(UseCurrentFilesEvent::UploadProgress { op_gen, bytes })
                }
                RunnerReply::BundleFinished { op_gen, result } => {
                    m.apply(UseCurrentFilesEvent::UploadFinished { op_gen, result })
                }
                _ => Vec::new(),
            },
            ActiveFlow::BringBack(m) => match reply {
                RunnerReply::Pairings { op_gen, result } => {
                    m.apply(BringBackEvent::PairingsLoaded { op_gen, result })
                }
                RunnerReply::Preview { op_gen, result } => {
                    m.apply(BringBackEvent::PreviewReady { op_gen, result })
                }
                RunnerReply::Branches { op_gen, result } => {
                    m.apply(BringBackEvent::LocalBranchesReady { op_gen, result })
                }
                RunnerReply::Prepared { op_gen, result } => {
                    m.apply(BringBackEvent::Prepared { op_gen, result })
                }
                RunnerReply::Updated { op_gen, result } => match &m.state {
                    BringBackState::Returning {
                        stage: crate::transfer::machine::ReturnStage::StagingLocal,
                        ..
                    } => m.apply(BringBackEvent::StageBegan {
                        op_gen,
                        result: result.map(|_| ()),
                    }),
                    BringBackState::Returning {
                        stage: crate::transfer::machine::ReturnStage::ImportingLocal,
                        ..
                    } => m.apply(BringBackEvent::Imported {
                        op_gen,
                        result: result.map(|_| ()),
                    }),
                    BringBackState::Returning {
                        stage: crate::transfer::machine::ReturnStage::CreatingWorktree,
                        ..
                    } => m.apply(BringBackEvent::WorktreeCreated {
                        op_gen,
                        result: result.map(|b| *b),
                    }),
                    _ => Vec::new(),
                },
                RunnerReply::BundleProgress { op_gen, bytes } => {
                    m.apply(BringBackEvent::DownloadProgress { op_gen, bytes })
                }
                RunnerReply::BundleFinished { op_gen, result } => {
                    m.apply(BringBackEvent::DownloadFinished { op_gen, result })
                }
                _ => Vec::new(),
            },
        };
        self.sync_inputs(cx);
        self.dispatch(effects, cx);
        cx.notify();
    }

    fn on_ui_effect(&mut self, effect: UiEffect, cx: &mut Context<Self>) {
        match effect {
            UiEffect::Reply(reply) => self.on_runner_reply(*reply, cx),
            UiEffect::Toast(text) => cx.emit(TransferSheetEvent::Toast(text)),
            UiEffect::Banner(text) => cx.emit(TransferSheetEvent::Banner(text)),
            UiEffect::LaunchSubmitted(id) => cx.emit(TransferSheetEvent::LaunchSubmitted(id)),
            UiEffect::OpenRemoteProject { server_id, .. } => {
                cx.emit(TransferSheetEvent::OpenRemoteProject { server_id })
            }
            UiEffect::SeedFinishedForLaunch { context } => {
                cx.emit(TransferSheetEvent::SeedFinishedForLaunch { context })
            }
            UiEffect::OpenLocalWorktree(wt) => cx.emit(TransferSheetEvent::OpenLocalWorktree(wt)),
            UiEffect::Close => cx.emit(TransferSheetEvent::Close),
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        let effects = match &mut self.flow {
            ActiveFlow::Seed(m) => m.apply(SeedEvent::Cancel),
            ActiveFlow::UseCurrentFiles(m) => m.apply(UseCurrentFilesEvent::Cancel),
            ActiveFlow::BringBack(m) => m.apply(BringBackEvent::Cancel),
        };
        self.dispatch(effects, cx);
    }

    fn render_seed(&self, m: &SeedMachine, cx: &mut Context<Self>) -> AnyElement {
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
                                .flex()
                                .flex_col()
                                .gap(style::space::S2)
                                .px(style::r(11.))
                                .py(style::r(8.))
                                .border_t_1()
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
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(style::r(8.))
                                        .child(
                                            icon(Icon::Repo, style::icon::I13)
                                                .text_color(style::muted()),
                                        )
                                        .child(
                                            div()
                                                .ty(style::ty::LABEL)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(style::strong())
                                                .child(SharedString::from(name)),
                                        ),
                                )
                                .child(
                                    div()
                                        .pl(style::r(21.))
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
                    sheet::block(
                        Icon::Repo,
                        format!("Choose a local Git project to copy to {host}"),
                        style::text(),
                        rows,
                    )
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title(
                        &format!("Copy from This Mac to {host}"),
                        "",
                        cx,
                    ))
                    .child(sheet::note(
                        "Choose a repository explicitly. Local edits and chat history stay on This Mac.",
                        style::muted(),
                    ))
                    .child(
                        div()
                            .px(style::r(10.))
                            .py(style::r(6.))
                            .rounded(style::radius::R6)
                            .border_1()
                            .border_color(style::edge())
                            .bg(style::bg())
                            .child(self.primary_input.clone()),
                    )
                    .child(body)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(style::r(8.))
                            .child(
                                sheet::button("transfer-cancel", "Cancel", sheet::Look::Quiet)
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                            ),
                    )
                    .into_any_element()
            }
            SeedState::Confirming {
                repo,
                dest_error,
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
                                format_bytes(shown_bytes)
                            )
                        } else if repo_bytes.is_some() {
                            format!("Main branch history (~{})", format_bytes(shown_bytes))
                        } else {
                            "Main branch history (measuring size…)".to_owned()
                        };
                        let rows = vec![
                            sheet::line(
                                "R",
                                style::accent(),
                                "Source path".into(),
                                repo.main_root.clone(),
                            ),
                            sheet::line(
                                "H",
                                style::muted(),
                                "HEAD commit".into(),
                                short_oid(&p.token.head).to_owned(),
                            ),
                            sheet::line(
                                "B",
                                style::muted(),
                                "Copied history".into(),
                                repo.main_branch
                                    .clone()
                                    .unwrap_or_else(|| "main".to_owned()),
                            ),
                        ];
                        sheet::block(
                            if large { Icon::Warn } else { Icon::Check },
                            heading,
                            if large { style::wait() } else { style::text() },
                            rows,
                        )
                    }
                    Load::Failed(e) => sheet::inline_error(e).into_any_element(),
                };
                let can_copy = matches!(preview, Load::Ready(_)) && dest_error.is_none();
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title(
                        &format!("Copy {} to {host}", repo.name),
                        "",
                        cx,
                    ))
                    .child(sheet::note(
                        "Copies the main branch and its history into a new folder on the server. Local edits and chat history remain on This Mac.",
                        style::muted(),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(style::space::S4)
                            .child(
                                div()
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::muted())
                                    .child(format!("Destination folder on {host}")),
                            )
                            .child(
                                div()
                                    .px(style::r(10.))
                                    .py(style::r(6.))
                                    .rounded(style::radius::R6)
                                    .border_1()
                                    .border_color(style::edge())
                                    .bg(style::bg())
                                    .child(self.primary_input.clone()),
                            )
                            .children(dest_error.as_deref().map(sheet::inline_error)),
                    )
                    .child(preview_block)
                    .children(error.as_deref().map(sheet::inline_error))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(style::r(8.))
                            .child(
                                sheet::button("transfer-back", "Back", sheet::Look::Quiet)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let ActiveFlow::Seed(m) = &mut this.flow {
                                            let effects = m.apply(SeedEvent::BackToPicker);
                                            this.sync_inputs(cx);
                                            this.dispatch(effects, cx);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(style::r(8.))
                                    .child(
                                        sheet::button(
                                            "transfer-cancel",
                                            "Cancel",
                                            sheet::Look::Quiet,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                                    )
                                    .child(if can_copy {
                                        sheet::button(
                                            "transfer-confirm-seed",
                                            format!("Copy to {host}"),
                                            sheet::Look::Plain,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let ActiveFlow::Seed(m) = &mut this.flow {
                                                let tid = new_transfer_id();
                                                let effects = m.apply(SeedEvent::Confirm {
                                                    transfer_id: tid,
                                                });
                                                this.sync_inputs(cx);
                                                this.dispatch(effects, cx);
                                                cx.notify();
                                            }
                                        }))
                                    } else {
                                        sheet::button_off(
                                            "transfer-confirm-seed",
                                            format!("Copy to {host}"),
                                            sheet::Look::Plain,
                                        )
                                    }),
                            ),
                    )
                    .into_any_element()
            }
            SeedState::Running {
                stage,
                bytes_sent,
                total_bytes,
                ..
            } => {
                let label = if matches!(stage, SeedStage::Uploading) && *total_bytes > 0 {
                    format!(
                        "{} ({} / {})",
                        stage.label(&host),
                        format_bytes(*bytes_sent),
                        format_bytes(*total_bytes)
                    )
                } else {
                    stage.label(&host)
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title(&format!("Copying to {host}"), "", cx))
                    .child(sheet::checking(&label, cx))
                    .child(
                        div().flex().justify_end().child(
                            sheet::button("transfer-cancel", "Cancel", sheet::Look::Quiet)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                    )
                    .into_any_element()
            }
            SeedState::Failed { stage, error, .. } => div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(sheet::title(&format!("Copy to {host} failed"), "", cx))
                .child(sheet::inline_error(error))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(style::r(8.))
                        .when(*stage == SeedStage::ConfirmingLocalPairing, |d| {
                            d.child(
                                sheet::button(
                                    "transfer-retry-pairing",
                                    "Retry pairing",
                                    sheet::Look::Plain,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let ActiveFlow::Seed(m) = &mut this.flow {
                                            let effects = m.apply(SeedEvent::RetryLocalPairing);
                                            this.dispatch(effects, cx);
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                        })
                        .child(
                            sheet::button("transfer-cancel", "Close", sheet::Look::Quiet)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                )
                .into_any_element(),
            SeedState::Done { dest_path, .. } => div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(sheet::title(&format!("Copied to {host}"), "", cx))
                .child(sheet::note(dest_path, style::muted()))
                .into_any_element(),
        }
    }

    fn render_preview_details(
        &self,
        preview: &TransferPreview,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let summary_rows = vec![
            sheet::line(
                "H",
                style::accent(),
                "Revision".into(),
                short_oid(&preview.token.head).to_owned(),
            ),
            sheet::line(
                "M",
                style::muted(),
                "Tracked edits / deletions".into(),
                format!(
                    "{} edits · {} deletions",
                    preview.tracked_changes, preview.deletions
                ),
            ),
            sheet::line(
                "U",
                style::muted(),
                "Untracked / ignored".into(),
                format!(
                    "{} untracked · {} ignored (stay home)",
                    preview.untracked_count, preview.ignored_count
                ),
            ),
            sheet::line(
                "S",
                if preview.total_bytes > MAX_TRANSFER_BUNDLE_BYTES {
                    style::fail()
                } else if is_large_transfer(preview.total_bytes) {
                    style::wait()
                } else {
                    style::muted()
                },
                "Size / limit".into(),
                format!(
                    "{} / {}",
                    format_bytes(preview.total_bytes),
                    format_bytes(MAX_TRANSFER_BUNDLE_BYTES)
                ),
            ),
        ];
        out.push(sheet::block(
            Icon::Branch,
            "Files included in this snapshot".to_owned(),
            style::text(),
            summary_rows,
        ));

        if !preview.files.is_empty() {
            let expanded = self.preview_files_expanded;
            let limit = if expanded { preview.files.len() } else { 40 };
            let mut file_rows: Vec<_> = preview
                .files
                .iter()
                .take(limit)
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
                    let mut detail = format_bytes(f.size_bytes);
                    if f.sensitive {
                        detail.push_str(" · sensitive");
                    } else if f.untracked {
                        detail.push_str(" · untracked");
                    }
                    sheet::line(&f.status.to_string(), color, f.path.clone(), detail)
                })
                .collect();
            let total_listed = preview.files.len();
            if total_listed > 40 {
                let toggle_label = if expanded {
                    "Show fewer".to_owned()
                } else {
                    format!("Show all {total_listed} files")
                };
                file_rows.push(
                    div().child(
                        div()
                            .id("transfer-preview-files-toggle")
                            .px(style::r(11.))
                            .py(style::r(7.))
                            .border_t_1()
                            .border_color(style::border())
                            .ty(style::ty::LABEL)
                            .text_color(style::accent())
                            .cursor_pointer()
                            .hover(|s| s.bg(style::hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.preview_files_expanded = !this.preview_files_expanded;
                                cx.notify();
                            }))
                            .child(SharedString::from(toggle_label)),
                    ),
                );
            }
            let heading = if preview.omitted_files > 0 {
                format!("Files ({total_listed}, +{} omitted)", preview.omitted_files)
            } else if !expanded && total_listed > 40 {
                format!("Files (40 of {total_listed})")
            } else {
                format!("Files ({total_listed})")
            };
            out.push(sheet::block(Icon::File, heading, style::text2(), file_rows));
        }

        if !preview.sensitive_paths.is_empty() || !preview.warnings.is_empty() {
            let mut warn_rows = Vec::new();
            for path in &preview.sensitive_paths {
                warn_rows.push(sheet::line(
                    "!",
                    style::wait(),
                    path.clone(),
                    "possibly sensitive".to_owned(),
                ));
            }
            for w in &preview.warnings {
                warn_rows.push(sheet::line("!", style::wait(), w.clone(), String::new()));
            }
            out.push(sheet::block(
                Icon::Warn,
                "Check before sending".to_owned(),
                style::wait(),
                warn_rows,
            ));
        }

        if !preview.omissions.is_empty() {
            let rows = preview
                .omissions
                .iter()
                .take(20)
                .map(|o| sheet::line("·", style::faint(), o.clone(), "stays on source".to_owned()))
                .collect();
            out.push(sheet::block(
                Icon::Warn,
                "Omitted ignored files (configure secrets separately on server)".to_owned(),
                style::muted(),
                rows,
            ));
        }
        out
    }

    fn render_use_current_files(
        &self,
        m: &UseCurrentFilesMachine,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title(
                        &format!("Use current files on {host}"),
                        "",
                        cx,
                    ))
                    .child(body)
                    .children(error.as_deref().map(sheet::inline_error))
                    .child(
                        div().flex().justify_end().child(
                            sheet::button("transfer-cancel", "Cancel", sheet::Look::Quiet)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                    )
                    .into_any_element()
            }
            UseCurrentFilesState::Previewing {
                dest_root,
                mode,
                preview,
                branch_error,
                trust_setup,
                stale_error,
                error,
                ..
            } => {
                let committed_only = matches!(mode, TransferMode::CommittedOnly {});
                let trust_setup = *trust_setup;
                let can_send = m.can_send();
                let preview_els = match preview {
                    Load::Loading => {
                        vec![sheet::checking("Scanning local working tree…", cx)]
                    }
                    Load::Ready(p) => self.render_preview_details(p, cx),
                    Load::Failed(e) => vec![sheet::inline_error(e).into_any_element()],
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title(
                        &format!("Use current files on {host}"),
                        "",
                        cx,
                    ))
                    .child(sheet::note(
                        &format!(
                            "Sends a one-time snapshot of {} to {host} ({dest_root}) with a new prompt (no prior turns).",
                            m.ctx.local_project_name
                        ),
                        style::muted(),
                    ))
                    .children(stale_error.as_deref().map(sheet::inline_error))
                    .child(
                        sheet::checkbox(
                            "transfer-committed-only",
                            "Committed files only (starts at local HEAD, including unpushed commits)",
                            None,
                            committed_only,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                                this.preview_files_expanded = false;
                                let effects = m.apply(UseCurrentFilesEvent::ToggleCommittedOnly(
                                    !committed_only,
                                ));
                                this.dispatch(effects, cx);
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        sheet::checkbox(
                            "transfer-trust-setup",
                            "Trust project setup hooks on the server (unchecked skips hooks from copied files)",
                            None,
                            trust_setup,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                                let effects =
                                    m.apply(UseCurrentFilesEvent::ToggleTrustSetup(!trust_setup));
                                this.dispatch(effects, cx);
                                cx.notify();
                            }
                        })),
                    )
                    .children(preview_els)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(style::space::S4)
                            .child(
                                div()
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::muted())
                                    .child(format!("New destination branch on {host}")),
                            )
                            .child(
                                div()
                                    .px(style::r(10.))
                                    .py(style::r(6.))
                                    .rounded(style::radius::R6)
                                    .border_1()
                                    .border_color(style::edge())
                                    .bg(style::bg())
                                    .child(self.primary_input.clone()),
                            )
                            .children(branch_error.as_deref().map(sheet::inline_error)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(style::space::S4)
                            .child(
                                div()
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::muted())
                                    .child("New prompt (required)"),
                            )
                            .child(
                                div()
                                    .min_h(style::r(56.))
                                    .px(style::r(10.))
                                    .py(style::r(6.))
                                    .rounded(style::radius::R6)
                                    .border_1()
                                    .border_color(style::edge())
                                    .bg(style::bg())
                                    .child(self.prompt_input.clone()),
                            ),
                    )
                    .child(
                        div()
                            .px(style::r(10.))
                            .py(style::r(8.))
                            .rounded(style::radius::R6)
                            .border_1()
                            .border_color(style::wait())
                            .bg(style::mix(style::wait(), 0.08, style::panel()))
                            .ty(style::ty::CAPTION)
                            .text_color(style::text2())
                            .child(PUBLISHING_NOTICE),
                    )
                    .children(error.as_deref().map(sheet::inline_error))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(style::r(8.))
                            .child(
                                sheet::button("transfer-refresh", "Refresh", sheet::Look::Quiet)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                                            let effects =
                                                m.apply(UseCurrentFilesEvent::RefreshPreview);
                                            this.dispatch(effects, cx);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(style::r(8.))
                                    .child(
                                        sheet::button(
                                            "transfer-cancel",
                                            "Cancel",
                                            sheet::Look::Quiet,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                                    )
                                    .child(if can_send {
                                        sheet::button(
                                            "transfer-send",
                                            format!("Send to {host}"),
                                            sheet::Look::Plain,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let ActiveFlow::UseCurrentFiles(m) = &mut this.flow {
                                                let effects = m.apply(UseCurrentFilesEvent::Send {
                                                    transfer_id: new_transfer_id(),
                                                    request_id: LaunchRequestId(
                                                        chasm_client::new_action_id(),
                                                    ),
                                                });
                                                this.dispatch(effects, cx);
                                                cx.notify();
                                            }
                                        }))
                                    } else {
                                        sheet::button_off(
                                            "transfer-send",
                                            format!("Send to {host}"),
                                            sheet::Look::Plain,
                                        )
                                    }),
                            ),
                    )
                    .into_any_element()
            }
            UseCurrentFilesState::Sending {
                stage,
                bytes_sent,
                total_bytes,
                ..
            } => {
                let label = if matches!(stage, crate::transfer::machine::SendStage::Uploading)
                    && *total_bytes > 0
                {
                    format!(
                        "{} ({} / {})",
                        stage.label(&host),
                        format_bytes(*bytes_sent),
                        format_bytes(*total_bytes)
                    )
                } else {
                    stage.label(&host)
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title(&format!("Sending files to {host}"), "", cx))
                    .child(sheet::checking(&label, cx))
                    .child(sheet::note(
                        "Local chats and approvals stay usable while this uploads.",
                        style::faint(),
                    ))
                    .child(
                        div().flex().justify_end().child(
                            sheet::button("transfer-cancel", "Cancel", sheet::Look::Quiet)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                    )
                    .into_any_element()
            }
            UseCurrentFilesState::HandedOff { .. } => div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(sheet::checking(&format!("Launching agent on {host}…"), cx))
                .into_any_element(),
        }
    }

    fn render_bring_back(&self, m: &BringBackMachine, cx: &mut Context<Self>) -> AnyElement {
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
                                    .flex()
                                    .flex_col()
                                    .gap(style::space::S2)
                                    .px(style::r(11.))
                                    .py(style::r(8.))
                                    .border_t_1()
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
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(style::r(8.))
                                            .child(
                                                icon(Icon::Repo, style::icon::I13)
                                                    .text_color(style::muted()),
                                            )
                                            .child(
                                                div()
                                                    .ty(style::ty::LABEL)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(style::strong())
                                                    .child(SharedString::from(name)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .pl(style::r(21.))
                                            .ty(style::ty::CAPTION.mono())
                                            .text_color(style::faint())
                                            .child(SharedString::from(root)),
                                    ),
                            )
                        })
                        .collect();
                    sheet::block(
                        Icon::Repo,
                        "Choose the local Git repository for this review worktree".to_owned(),
                        style::text(),
                        rows,
                    )
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title("Bring changes back", "", cx))
                    .child(sheet::note(
                        &format!(
                            "This worktree on {host} has no confirmed local repository pairing. Choose the local repository explicitly by path."
                        ),
                        style::muted(),
                    ))
                    .when(!*pairings_loading, |d| {
                        d.child(
                            div()
                                .px(style::r(10.))
                                .py(style::r(6.))
                                .rounded(style::radius::R6)
                                .border_1()
                                .border_color(style::edge())
                                .bg(style::bg())
                                .child(self.primary_input.clone()),
                        )
                    })
                    .child(body)
                    .children(error.as_deref().map(sheet::inline_error))
                    .child(
                        div().flex().justify_end().gap(style::r(8.)).child(
                            sheet::button("transfer-cancel", "Cancel", sheet::Look::Quiet)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                    )
                    .into_any_element()
            }
            BringBackState::Inspecting {
                mode,
                preview,
                branch_error,
                error,
                ..
            } => {
                let include_uncommitted = matches!(mode, TransferMode::WorkingTree {});
                let show_uncommitted_toggle =
                    m.had_uncommitted || m.ctx.remote_agent_working || !include_uncommitted;
                let can_confirm = m.can_confirm();
                let preview_els = match preview {
                    Load::Loading => {
                        vec![sheet::checking(
                            &format!("Inspecting changes on {host}…"),
                            cx,
                        )]
                    }
                    Load::Ready(p) => self.render_preview_details(p, cx),
                    Load::Failed(e) => vec![sheet::inline_error(e).into_any_element()],
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title("Bring changes back", "", cx))
                    .child(sheet::note(
                        &format!(
                            "Creates a new local review worktree in {}. Never merges, publishes, or modifies any existing local checkout; the remote agent on {host} remains available.",
                            m.ctx.local_project_name
                        ),
                        style::muted(),
                    ))
                    .when(m.ctx.remote_agent_working, |d| {
                        d.child(sheet::inline_error(
                            "The remote agent is currently working. Uncommitted edits require a stable snapshot, or choose the last committed revision.",
                        ))
                    })
                    .when(show_uncommitted_toggle, |d| {
                        d.child(
                            sheet::checkbox(
                                "transfer-include-uncommitted",
                                "Include uncommitted remote edits as uncommitted changes in the new review worktree",
                                None,
                                include_uncommitted,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let ActiveFlow::BringBack(m) = &mut this.flow {
                                    let effects = m.apply(
                                        BringBackEvent::ToggleIncludeUncommitted(
                                            !include_uncommitted,
                                        ),
                                    );
                                    this.dispatch(effects, cx);
                                    cx.notify();
                                }
                            })),
                        )
                    })
                    .children(preview_els)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(style::space::S4)
                            .child(
                                div()
                                    .ty(style::ty::CAPTION)
                                    .text_color(style::muted())
                                    .child("New local review worktree branch (This Mac)"),
                            )
                            .child(
                                div()
                                    .px(style::r(10.))
                                    .py(style::r(6.))
                                    .rounded(style::radius::R6)
                                    .border_1()
                                    .border_color(style::edge())
                                    .bg(style::bg())
                                    .child(self.primary_input.clone()),
                            )
                            .children(branch_error.as_deref().map(sheet::inline_error)),
                    )
                    .children(error.as_deref().map(sheet::inline_error))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(style::r(8.))
                            .child(
                                sheet::button("transfer-cancel", "Cancel", sheet::Look::Quiet)
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                            )
                            .child(if can_confirm {
                                sheet::button(
                                    "transfer-bring-back",
                                    "Create review worktree",
                                    sheet::Look::Plain,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let ActiveFlow::BringBack(m) = &mut this.flow {
                                        let effects = m.apply(BringBackEvent::Confirm {
                                            transfer_id: new_transfer_id(),
                                        });
                                        this.dispatch(effects, cx);
                                        cx.notify();
                                    }
                                }))
                            } else {
                                sheet::button_off(
                                    "transfer-bring-back",
                                    "Create review worktree",
                                    sheet::Look::Plain,
                                )
                            }),
                    )
                    .into_any_element()
            }
            BringBackState::Returning {
                stage,
                bytes_received,
                total_bytes,
                ..
            } => {
                let label = if matches!(stage, crate::transfer::machine::ReturnStage::Downloading)
                    && *total_bytes > 0
                {
                    format!(
                        "{} ({} / {})",
                        stage.label(&host),
                        format_bytes(*bytes_received),
                        format_bytes(*total_bytes)
                    )
                } else {
                    stage.label(&host)
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(style::r(12.))
                    .child(sheet::title("Bringing changes back", "", cx))
                    .child(sheet::checking(&label, cx))
                    .child(
                        div().flex().justify_end().child(
                            sheet::button("transfer-cancel", "Cancel", sheet::Look::Quiet)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                    )
                    .into_any_element()
            }
            BringBackState::Done { branch, .. } => div()
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(
                    div()
                        .ty(style::ty::BODY)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(style::strong())
                        .child(SharedString::from(format!(
                            "Review worktree ready: {branch}"
                        ))),
                )
                .into_any_element(),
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
        let body = match &self.flow {
            ActiveFlow::Seed(m) => self.render_seed(m, cx),
            ActiveFlow::UseCurrentFiles(m) => self.render_use_current_files(m, cx),
            ActiveFlow::BringBack(m) => self.render_bring_back(m, cx),
        };
        let body = div()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(body);
        sheet::sheet(KEY_CONTEXT, &self.focus, window, body)
            .children(maybe_target(|| "transfer-sheet"))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.cancel(cx)))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel(cx)),
            )
    }
}
