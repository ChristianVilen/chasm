//! **Use current files**: [`UseCurrentFilesMachine`].

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UseCurrentFilesContext {
    pub server_id: ServerId,
    pub host_name: String,
    pub dest_store_id: String,
    pub dest_channel: String,
    pub source_store_id: String,
    pub local_project: ProjectId,
    pub local_project_name: String,
    pub local_worktree: WorktreeRef,
    pub local_branch: Option<String>,
    /// What the branch merges into, which its commits are listed since.
    pub base: Option<String>,
    pub origin_url: Option<String>,
    pub origin_session: Option<chasm_model::SessionId>,
    pub prompt: String,
    /// What is attached to the chat's draft, as this machine has it.
    pub attachments: Vec<chasm_model::Attachment>,
    pub agent: LaunchAgent,
    /// The server's project and what was sent there by the launch this one
    /// tries again. It goes by itself if the files are still the same.
    pub again: Option<(ProjectId, CurrentFiles)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PairingStatus {
    Loading,
    /// Matching origin-URL checkout(s) on server awaiting explicit confirmation.
    Suggestions {
        items: Vec<PairingSuggestion>,
        ambiguous: bool,
    },
    /// No matching checkout on the server; offer **Create a copy on `<host>`…**.
    NoMatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendStage {
    NegotiatingBase,
    PreparingBundle,
    StagingRemote,
    Uploading,
    Importing,
}

impl SendStage {
    pub(crate) fn label(self, host: &str) -> String {
        match self {
            Self::NegotiatingBase => format!("Checking shared history with {host}…"),
            Self::PreparingBundle => "Rechecking and freezing local files…".to_owned(),
            Self::StagingRemote => format!("Reserving space on {host}…"),
            Self::Uploading => format!("Uploading snapshot to {host}…"),
            Self::Importing => format!("Importing snapshot on {host}…"),
        }
    }
}

/// Active send phase for [`UseCurrentFilesMachine`]. Keeps `preview_token`
/// strictly inside `NegotiatingBase` and `manifest`/progress strictly inside
/// [`BundleTransfer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SendPhase {
    NegotiatingBase { preview_token: TransferPreviewToken },
    Transfer(BundleTransfer),
}

impl SendPhase {
    pub(crate) fn stage(&self) -> SendStage {
        match self {
            Self::NegotiatingBase { .. } => SendStage::NegotiatingBase,
            Self::Transfer(transfer) => match transfer.phase {
                BundlePhase::Preparing => SendStage::PreparingBundle,
                BundlePhase::Staging { .. } => SendStage::StagingRemote,
                BundlePhase::Copying { .. } => SendStage::Uploading,
                BundlePhase::Importing { .. } => SendStage::Importing,
            },
        }
    }

    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        match self {
            Self::NegotiatingBase { .. } => None,
            Self::Transfer(transfer) => transfer.progress(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UseCurrentFilesState {
    ResolvingPairing {
        status: PairingStatus,
        error: Option<String>,
    },
    Previewing {
        pairing_id: Option<String>,
        dest_project: ProjectId,
        dest_root: String,
        mode: TransferMode,
        preview: Load<TransferPreview>,
        branch: BranchSelection,
        prompt: String,
        /// Explicit user consent to run project setup hooks on the server for
        /// this snapshot. Always defaults to `false`.
        trust_setup: bool,
        stale_error: Option<String>,
        error: Option<String>,
    },
    Sending {
        pairing_id: Option<String>,
        dest_project: ProjectId,
        dest_root: String,
        mode: TransferMode,
        branch: String,
        prompt: String,
        trust_setup: bool,
        transfer_id: TransferId,
        request_id: LaunchRequestId,
        local_head: String,
        phase: SendPhase,
    },
    HandedOff {
        request_id: LaunchRequestId,
        transfer_id: TransferId,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum UseCurrentFilesEvent {
    PairingsLoaded {
        op_gen: u64,
        result: Result<Vec<RepoPairing>, String>,
    },
    SuggestionsLoaded {
        op_gen: u64,
        result: Result<(Vec<PairingSuggestion>, bool), String>,
    },
    ConfirmSuggestion {
        project: ProjectId,
        root: String,
    },
    PairingConfirmed {
        op_gen: u64,
        result: Result<RepoPairing, String>,
    },
    ToggleCommittedOnly(bool),
    ToggleTrustSetup(bool),
    RefreshPreview,
    PreviewReady {
        op_gen: u64,
        result: Result<TransferPreview, String>,
    },
    RemoteBranchesReady {
        op_gen: u64,
        result: Result<Vec<String>, String>,
    },
    SetBranch(String),
    SetPrompt(String),
    Send {
        transfer_id: TransferId,
        request_id: LaunchRequestId,
    },
    CandidateCommitsReady {
        op_gen: u64,
        candidates: Vec<String>,
    },
    CommonCommitsReady {
        op_gen: u64,
        result: Result<Vec<String>, String>,
    },
    BundlePrepared {
        op_gen: u64,
        result: Result<(Box<TransferRecord>, TransferManifest), TransferFailure>,
    },
    StageBegan {
        op_gen: u64,
        result: Result<(), String>,
    },
    UploadProgress {
        op_gen: u64,
        bytes: u64,
    },
    UploadFinished {
        op_gen: u64,
        result: Result<(), String>,
    },
    Imported {
        op_gen: u64,
        result: Result<(), String>,
    },
    Cancel,
}

#[derive(Clone, Debug)]
pub(crate) struct UseCurrentFilesMachine {
    pub ctx: UseCurrentFilesContext,
    pub state: UseCurrentFilesState,
    pub op_gen: u64,
    cached_remote_branches: Option<Vec<String>>,
    /// What the user sent.
    sent: Option<CurrentFiles>,
}

/// What a preview of the files to send starts from.
struct PreviewSetup {
    pairing_id: Option<String>,
    dest_project: ProjectId,
    dest_root: String,
    mode: TransferMode,
    trust_setup: bool,
    stale_error: Option<String>,
    /// The branch named already, if any.
    branch: Option<String>,
}

impl UseCurrentFilesMachine {
    pub(crate) fn new(ctx: UseCurrentFilesContext) -> (Self, Vec<Effect>) {
        let query = TransferFetch::ListPairings {
            source_project: Some(ctx.local_project.clone()),
            dest_store_id: Some(ctx.dest_store_id.clone()),
            dest_channel: Some(ctx.dest_channel.clone()),
        };
        let this = Self {
            ctx,
            state: UseCurrentFilesState::ResolvingPairing {
                status: PairingStatus::Loading,
                error: None,
            },
            op_gen: 1,
            cached_remote_branches: None,
            sent: None,
        };
        (this, vec![Effect::FetchLocal { op_gen: 1, query }])
    }

    pub(crate) fn handle_reply(&mut self, reply: RunnerReply) -> Vec<Effect> {
        let event = match reply {
            RunnerReply::Pairings { op_gen, result } => {
                UseCurrentFilesEvent::PairingsLoaded { op_gen, result }
            }
            RunnerReply::Suggestions { op_gen, result } => {
                UseCurrentFilesEvent::SuggestionsLoaded { op_gen, result }
            }
            RunnerReply::Preview { op_gen, result } => {
                UseCurrentFilesEvent::PreviewReady { op_gen, result }
            }
            RunnerReply::Branches { op_gen, result } => {
                UseCurrentFilesEvent::RemoteBranchesReady { op_gen, result }
            }
            RunnerReply::CandidateCommits { op_gen, candidates } => {
                UseCurrentFilesEvent::CandidateCommitsReady { op_gen, candidates }
            }
            RunnerReply::CommonCommits { op_gen, result } => {
                UseCurrentFilesEvent::CommonCommitsReady { op_gen, result }
            }
            RunnerReply::ActionCompleted {
                op_gen,
                purpose,
                result,
            } => match purpose {
                ActionPurpose::ConfirmLocalPairing => UseCurrentFilesEvent::PairingConfirmed {
                    op_gen,
                    result: expect_pairing(result),
                },
                ActionPurpose::Prepare => UseCurrentFilesEvent::BundlePrepared {
                    op_gen,
                    result: expect_prepared(result),
                },
                ActionPurpose::Stage => UseCurrentFilesEvent::StageBegan {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::Import => UseCurrentFilesEvent::Imported {
                    op_gen,
                    result: expect_updated(result).map(|_| ()),
                },
                ActionPurpose::ConfirmRemotePairing
                | ActionPurpose::Finalize
                | ActionPurpose::CreateReview
                | ActionPurpose::Discard => return Vec::new(),
            },
            RunnerReply::BundleProgress { op_gen, bytes } => {
                UseCurrentFilesEvent::UploadProgress { op_gen, bytes }
            }
            RunnerReply::BundleFinished { op_gen, result } => {
                UseCurrentFilesEvent::UploadFinished {
                    op_gen,
                    result: result.map_err(TransferFailure::into_message),
                }
            }
            _ => return Vec::new(),
        };
        self.apply(event)
    }

    /// Asks the server again what it didn't answer while it was away.
    pub(crate) fn server_back(&mut self) -> Vec<Effect> {
        match &mut self.state {
            UseCurrentFilesState::ResolvingPairing {
                status: status @ PairingStatus::NoMatch,
                error: error @ Some(_),
            } => {
                let Some(origin_url) = self.ctx.origin_url.clone() else {
                    return Vec::new();
                };
                *status = PairingStatus::Loading;
                *error = None;
                self.op_gen += 1;
                vec![Effect::FetchRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    query: TransferFetch::SuggestPairings { origin_url },
                }]
            }
            UseCurrentFilesState::Previewing {
                dest_project,
                branch,
                ..
            } if matches!(branch.existing, Load::Failed(_)) => {
                branch.existing = Load::Loading;
                vec![Effect::FetchRemoteBranches {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    project: dest_project.clone(),
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Returns whether the Send button should be enabled right now.
    pub(crate) fn can_send(&self) -> bool {
        let UseCurrentFilesState::Previewing {
            preview: Load::Ready(p),
            branch,
            prompt,
            ..
        } = &self.state
        else {
            return false;
        };
        branch.is_ready_valid()
            && self.says_something(prompt)
            && p.total_bytes <= MAX_TRANSFER_BUNDLE_BYTES
    }

    /// Whether there is anything to start an agent with.
    fn says_something(&self, prompt: &str) -> bool {
        !prompt.trim().is_empty() || !self.ctx.attachments.is_empty()
    }

    /// Whether the files of a launch tried again are being checked, so that
    /// there is nothing for the user to fill in yet.
    pub(crate) fn checking_again(&self) -> bool {
        self.ctx.again.is_some() && matches!(self.state, UseCurrentFilesState::Previewing { .. })
    }

    /// Whether a launch tried again can go: its files are as they were.
    pub(crate) fn sends_again(&self) -> bool {
        let UseCurrentFilesState::Previewing { branch, .. } = &self.state else {
            return false;
        };
        self.checking_again() && !matches!(branch.existing, Load::Loading) && self.can_send()
    }

    /// Leaves a launch tried again to the user once it can't go by itself.
    fn settle_again(&mut self) {
        let Some((_, files)) = &self.ctx.again else {
            return;
        };
        let UseCurrentFilesState::Previewing {
            preview,
            branch,
            stale_error,
            ..
        } = &mut self.state
        else {
            return;
        };
        if matches!(preview, Load::Loading) || matches!(branch.existing, Load::Loading) {
            return;
        }
        let changed = matches!(preview, Load::Ready(p) if p.token != files.token);
        if changed {
            *stale_error =
                Some("The files changed since the last try. Check them, then send.".to_owned());
        }
        if changed || !self.can_send() {
            self.ctx.again = None;
        }
    }

    /// Shows the files to send to `dest_project`, as they were chosen for
    /// the launch this one tries again, if it does.
    fn first_preview(
        &mut self,
        pairing_id: String,
        dest_project: ProjectId,
        dest_root: String,
    ) -> Vec<Effect> {
        // What was chosen for one project says nothing about another.
        self.ctx
            .again
            .take_if(|(project, _)| *project != dest_project);
        let (mode, trust_setup, branch) = match &self.ctx.again {
            Some((_, f)) => (f.token.mode, f.trust_setup, Some(f.branch.clone())),
            None => (TransferMode::WorkingTree {}, false, None),
        };
        self.enter_preview(PreviewSetup {
            pairing_id: Some(pairing_id),
            dest_project,
            dest_root,
            mode,
            trust_setup,
            stale_error: None,
            branch,
        })
    }

    fn enter_preview(&mut self, setup: PreviewSetup) -> Vec<Effect> {
        let PreviewSetup {
            pairing_id,
            dest_project,
            dest_root,
            mode,
            trust_setup,
            stale_error,
            branch,
        } = setup;
        self.op_gen += 1;
        let (branch, need_branches) = BranchSelection::from_cached(
            branch,
            self.ctx.local_branch.as_deref().unwrap_or("task"),
            "remote",
            self.cached_remote_branches.as_deref(),
        );
        let prompt = self.ctx.prompt.clone();
        self.state = UseCurrentFilesState::Previewing {
            pairing_id,
            dest_project: dest_project.clone(),
            dest_root,
            mode,
            preview: Load::Loading,
            branch,
            prompt,
            trust_setup,
            stale_error,
            error: None,
        };
        let mut effects = vec![Effect::FetchLocal {
            op_gen: self.op_gen,
            query: TransferFetch::Preview {
                project: self.ctx.local_project.clone(),
                worktree: self.ctx.local_worktree.path.clone(),
                mode,
                base: self.ctx.base.clone(),
            },
        }];
        if need_branches {
            effects.push(Effect::FetchRemoteBranches {
                op_gen: self.op_gen,
                server_id: self.ctx.server_id.clone(),
                project: dest_project,
            });
        }
        effects
    }

    /// Back to the preview with what was sent, and why it wasn't.
    fn bounce_to_preview(
        &mut self,
        setup: PreviewSetup,
        prompt: String,
        error: Option<String>,
    ) -> Vec<Effect> {
        self.ctx.prompt = prompt;
        let effects = self.enter_preview(setup);
        if error.is_some()
            && let UseCurrentFilesState::Previewing { error: slot, .. } = &mut self.state
        {
            *slot = error;
        }
        effects
    }

    fn prepare_outgoing(&mut self, candidate_bases: Vec<String>) -> Vec<Effect> {
        let UseCurrentFilesState::Sending {
            transfer_id,
            phase: SendPhase::NegotiatingBase { preview_token },
            ..
        } = self.state.clone()
        else {
            return Vec::new();
        };
        self.op_gen += 1;
        let (transfer, effect) = BundleTransfer::start_prepare(
            transfer_id.clone(),
            BundleDirection::Upload,
            self.op_gen,
            HostTarget::Local,
            TransferAction::PrepareOutgoing {
                transfer_id,
                project: self.ctx.local_project.clone(),
                worktree: self.ctx.local_worktree.path.clone(),
                token: preview_token,
                force_seed: false,
                candidate_bases,
                departure_transfer_id: None,
                is_return: false,
            },
        );
        if let UseCurrentFilesState::Sending { phase, .. } = &mut self.state {
            *phase = SendPhase::Transfer(transfer);
        }
        vec![effect]
    }

    pub(crate) fn apply(&mut self, event: UseCurrentFilesEvent) -> Vec<Effect> {
        match event {
            UseCurrentFilesEvent::PairingsLoaded { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let again = self.ctx.again.as_ref().map(|(project, _)| project);
                let result = result.map(|mut pairings| {
                    match (pairings.iter()).position(|p| Some(&p.dest_project_id) == again) {
                        Some(at) => vec![pairings.swap_remove(at)],
                        None => pairings,
                    }
                });
                match result {
                    Ok(pairings) if pairings.len() > 1 => {
                        let items = pairings
                            .into_iter()
                            .map(|p| PairingSuggestion {
                                project_id: p.dest_project_id,
                                root: p.dest_main_root,
                                origin_url: p.origin_url,
                            })
                            .collect();
                        self.state = UseCurrentFilesState::ResolvingPairing {
                            status: PairingStatus::Suggestions {
                                items,
                                ambiguous: true,
                            },
                            error: None,
                        };
                        Vec::new()
                    }
                    Ok(mut pairings) if pairings.len() == 1 => {
                        let p = pairings.remove(0);
                        self.first_preview(p.pairing_id, p.dest_project_id, p.dest_main_root)
                    }
                    Ok(_) => {
                        if let Some(origin_url) = self.ctx.origin_url.clone() {
                            self.op_gen += 1;
                            vec![Effect::FetchRemote {
                                op_gen: self.op_gen,
                                server_id: self.ctx.server_id.clone(),
                                query: TransferFetch::SuggestPairings { origin_url },
                            }]
                        } else {
                            self.state = UseCurrentFilesState::ResolvingPairing {
                                status: PairingStatus::NoMatch,
                                error: None,
                            };
                            Vec::new()
                        }
                    }
                    Err(e) => {
                        self.state = UseCurrentFilesState::ResolvingPairing {
                            status: PairingStatus::NoMatch,
                            error: Some(e),
                        };
                        Vec::new()
                    }
                }
            }
            UseCurrentFilesEvent::SuggestionsLoaded { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                self.state = match result {
                    Ok((items, ambiguous)) if !items.is_empty() => {
                        UseCurrentFilesState::ResolvingPairing {
                            status: PairingStatus::Suggestions { items, ambiguous },
                            error: None,
                        }
                    }
                    Ok(_) => UseCurrentFilesState::ResolvingPairing {
                        status: PairingStatus::NoMatch,
                        error: None,
                    },
                    Err(e) => UseCurrentFilesState::ResolvingPairing {
                        status: PairingStatus::NoMatch,
                        error: Some(e),
                    },
                };
                Vec::new()
            }
            UseCurrentFilesEvent::ConfirmSuggestion { project, root } => {
                self.op_gen += 1;
                vec![Effect::ActLocal {
                    op_gen: self.op_gen,
                    purpose: ActionPurpose::ConfirmLocalPairing,
                    action: Action::Transfer {
                        action: Box::new(TransferAction::ConfirmPairing {
                            source_store_id: self.ctx.source_store_id.clone(),
                            source_project_id: self.ctx.local_project.clone(),
                            dest_store_id: self.ctx.dest_store_id.clone(),
                            dest_channel: self.ctx.dest_channel.clone(),
                            dest_project_id: project,
                            dest_main_root: root,
                            origin_url: self.ctx.origin_url.clone(),
                        }),
                    },
                }]
            }
            UseCurrentFilesEvent::PairingConfirmed { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                match result {
                    Ok(p) => self.first_preview(p.pairing_id, p.dest_project_id, p.dest_main_root),
                    Err(e) => {
                        if let UseCurrentFilesState::ResolvingPairing { error, .. } =
                            &mut self.state
                        {
                            *error = Some(e);
                        }
                        Vec::new()
                    }
                }
            }
            UseCurrentFilesEvent::ToggleCommittedOnly(committed_only) => {
                let UseCurrentFilesState::Previewing {
                    pairing_id,
                    dest_project,
                    dest_root,
                    branch,
                    prompt,
                    trust_setup,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let next_mode = if committed_only {
                    TransferMode::CommittedOnly {}
                } else {
                    TransferMode::WorkingTree {}
                };
                self.ctx.prompt = prompt;
                self.enter_preview(PreviewSetup {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode: next_mode,
                    trust_setup,
                    stale_error: None,
                    branch: Some(branch.name),
                })
            }
            UseCurrentFilesEvent::ToggleTrustSetup(next) => {
                if let UseCurrentFilesState::Previewing { trust_setup, .. } = &mut self.state {
                    *trust_setup = next;
                }
                Vec::new()
            }
            UseCurrentFilesEvent::RefreshPreview => {
                let UseCurrentFilesState::Previewing {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                self.ctx.prompt = prompt;
                self.enter_preview(PreviewSetup {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    trust_setup,
                    stale_error: None,
                    branch: Some(branch.name),
                })
            }
            UseCurrentFilesEvent::PreviewReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Previewing { preview, .. } = &mut self.state {
                    *preview = match result {
                        Ok(p) => Load::Ready(p),
                        Err(e) => Load::Failed(e),
                    };
                }
                self.settle_again();
                Vec::new()
            }
            UseCurrentFilesEvent::RemoteBranchesReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Previewing { branch, .. } = &mut self.state {
                    let base = self.ctx.local_branch.as_deref().unwrap_or("task");
                    let named = branch.name.clone();
                    let own = !named.starts_with(&unique_branch_name(base, "remote", &[]));
                    // A failed launch can leave its branch on the server.
                    let (base, suffix) = match &self.ctx.again {
                        Some(_) if own => (named.as_str(), "2"),
                        _ => (base, "remote"),
                    };
                    if let Some(cached) = branch.apply_existing(result, base, suffix) {
                        self.cached_remote_branches = Some(cached);
                    }
                }
                self.settle_again();
                Vec::new()
            }
            UseCurrentFilesEvent::SetBranch(next) => {
                // The field reports text set by the sheet as an edit too.
                if let UseCurrentFilesState::Previewing { branch, error, .. } = &mut self.state
                    && branch.name != next
                {
                    branch.set_name(next);
                    *error = None;
                }
                Vec::new()
            }
            UseCurrentFilesEvent::SetPrompt(next) => {
                self.ctx.prompt = next.clone();
                if let UseCurrentFilesState::Previewing { prompt, error, .. } = &mut self.state
                    && *prompt != next
                {
                    *prompt = next;
                    *error = None;
                }
                Vec::new()
            }
            UseCurrentFilesEvent::Send {
                transfer_id,
                request_id,
            } => {
                let UseCurrentFilesState::Previewing {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    preview: Load::Ready(preview),
                    branch,
                    prompt,
                    trust_setup,
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if branch.error.is_some() || branch.name.trim().is_empty() {
                    return Vec::new();
                }
                if !self.says_something(&prompt) {
                    if let UseCurrentFilesState::Previewing { error, .. } = &mut self.state {
                        *error = Some("Enter a new prompt to send with these files.".to_owned());
                    }
                    return Vec::new();
                }
                if preview.total_bytes > MAX_TRANSFER_BUNDLE_BYTES {
                    if let UseCurrentFilesState::Previewing { error, .. } = &mut self.state {
                        *error = Some(format!(
                            "Files ({}) exceed the {} transfer limit.",
                            crate::fmt::bytes(preview.total_bytes),
                            crate::fmt::bytes(MAX_TRANSFER_BUNDLE_BYTES)
                        ));
                    }
                    return Vec::new();
                }
                self.op_gen += 1;
                self.ctx.again = None;
                self.sent = Some(CurrentFiles {
                    token: preview.token.clone(),
                    branch: branch.name.trim().to_owned(),
                    trust_setup,
                });
                let local_head = preview.token.head.clone();
                // Negotiate shared history via CommonCommits before preparing
                // the bundle so paired checkouts produce incremental bundles
                // instead of always sending full history.
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch: branch.name.trim().to_owned(),
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head: local_head.clone(),
                    phase: SendPhase::NegotiatingBase {
                        preview_token: preview.token,
                    },
                };
                vec![Effect::ListLocalCandidateCommits {
                    op_gen: self.op_gen,
                    path: PathBuf::from(&self.ctx.local_worktree.path),
                    fallback_head: local_head,
                }]
            }
            UseCurrentFilesEvent::CandidateCommitsReady { op_gen, candidates } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    dest_project,
                    phase: SendPhase::NegotiatingBase { .. },
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if candidates.is_empty() {
                    return self.prepare_outgoing(Vec::new());
                }
                self.op_gen += 1;
                vec![Effect::FetchRemote {
                    op_gen: self.op_gen,
                    server_id: self.ctx.server_id.clone(),
                    query: TransferFetch::CommonCommits {
                        project: dest_project,
                        candidates,
                    },
                }]
            }
            UseCurrentFilesEvent::CommonCommitsReady { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                // Fall back to empty candidate_bases (full seed) only when
                // negotiation fails or finds no shared commits.
                self.prepare_outgoing(result.unwrap_or_default())
            }
            UseCurrentFilesEvent::BundlePrepared { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    phase: SendPhase::Transfer(mut transfer),
                    ..
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                let (_rec, manifest) = match result {
                    Ok(pair) => pair,
                    Err(failure) => {
                        let (stale, err) = match failure {
                            TransferFailure::PreviewChanged(_) => (
                                Some(
                                    "The files changed meanwhile. Check them, then send them."
                                        .to_owned(),
                                ),
                                None,
                            ),
                            other => (None, Some(other.into_message())),
                        };
                        return self.bounce_to_preview(
                            PreviewSetup {
                                pairing_id,
                                dest_project,
                                dest_root,
                                mode,
                                trust_setup,
                                stale_error: stale,
                                branch: Some(branch),
                            },
                            prompt,
                            err,
                        );
                    }
                };
                let departure_tip = manifest.tip_oid.clone();
                let local_head = manifest.source_head.clone();
                if !transfer.mark_staging(manifest) {
                    return Vec::new();
                }
                self.op_gen += 1;
                let Some(effect) = transfer.stage_effect(
                    self.op_gen,
                    HostTarget::Remote(self.ctx.server_id.clone()),
                    TransferDirection::Incoming {},
                    dest_project.clone(),
                    // Local pairings live on the Mac daemon, not the destination.
                    None,
                    None,
                    Some(departure_tip),
                ) else {
                    return Vec::new();
                };
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                };
                vec![effect]
            }
            UseCurrentFilesEvent::StageBegan { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(mut transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        PreviewSetup {
                            pairing_id,
                            dest_project,
                            dest_root,
                            mode,
                            trust_setup,
                            stale_error: None,
                            branch: Some(branch),
                        },
                        prompt,
                        Some(error),
                    );
                }
                self.op_gen += 1;
                let Some(effect) =
                    transfer.advance_to_copying(self.op_gen, self.ctx.server_id.clone(), "")
                else {
                    return Vec::new();
                };
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                };
                vec![effect]
            }
            UseCurrentFilesEvent::UploadProgress { op_gen, bytes } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                if let UseCurrentFilesState::Sending {
                    phase: SendPhase::Transfer(transfer),
                    ..
                } = &mut self.state
                {
                    transfer.record_progress(bytes);
                }
                Vec::new()
            }
            UseCurrentFilesEvent::UploadFinished { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(mut transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        PreviewSetup {
                            pairing_id,
                            dest_project,
                            dest_root,
                            mode,
                            trust_setup,
                            stale_error: None,
                            branch: Some(branch),
                        },
                        prompt,
                        Some(error),
                    );
                }
                self.op_gen += 1;
                let Some(effect) = transfer.advance_to_importing(
                    self.op_gen,
                    HostTarget::Remote(self.ctx.server_id.clone()),
                    dest_project.clone(),
                    INCOMING_REF_PREFIX,
                ) else {
                    return Vec::new();
                };
                self.state = UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                };
                vec![effect]
            }
            UseCurrentFilesEvent::Imported { op_gen, result } => {
                if op_gen != self.op_gen {
                    return Vec::new();
                }
                let UseCurrentFilesState::Sending {
                    pairing_id,
                    dest_project,
                    dest_root,
                    mode,
                    branch,
                    prompt,
                    trust_setup,
                    transfer_id,
                    request_id,
                    local_head,
                    phase: SendPhase::Transfer(transfer),
                } = self.state.clone()
                else {
                    return Vec::new();
                };
                if let Err(error) = result {
                    return self.bounce_to_preview(
                        PreviewSetup {
                            pairing_id,
                            dest_project,
                            dest_root,
                            mode,
                            trust_setup,
                            stale_error: None,
                            branch: Some(branch),
                        },
                        prompt,
                        Some(error),
                    );
                }
                let Some(manifest) = transfer.take_manifest() else {
                    return Vec::new();
                };
                self.op_gen += 1;
                let project = dest_project.clone();
                let launch = RemoteLaunch {
                    request_id,
                    store_id: self.ctx.dest_store_id.clone(),
                    channel: self.ctx.dest_channel.clone(),
                    digest: None,
                    project: dest_project,
                    target: LaunchTarget::NewWorktree {
                        start: None,
                        base: None,
                        name: Some(branch.clone()),
                    },
                    agent: self.ctx.agent.clone(),
                    prompt,
                    attachments: self.ctx.attachments.clone(),
                    snapshot: Some(transfer_id.0.clone()),
                    trust_setup,
                };
                let origin = TransferOrigin {
                    transfer_id: transfer_id.clone(),
                    departure_transfer_id: None,
                    departure_tip: Some(manifest.tip_oid),
                    local_project: Some(self.ctx.local_project.clone()),
                    local_branch: self.ctx.local_branch.clone(),
                    local_head_at_departure: Some(local_head),
                    return_transport_tip: None,
                };
                self.state = UseCurrentFilesState::HandedOff {
                    request_id,
                    transfer_id,
                };
                vec![
                    Effect::SubmitRemoteLaunch {
                        op_gen: self.op_gen,
                        server_id: self.ctx.server_id.clone(),
                        launch: Box::new(launch),
                        origin_host: HostId::Local,
                        origin_session: self.ctx.origin_session,
                        label: format!("{} › {branch}", self.ctx.host_name),
                        choice: self.sent.take().map(|files| LaunchChoice {
                            project,
                            project_name: self.ctx.local_project_name.clone(),
                            place: LaunchPlace::CurrentFiles(files),
                        }),
                        origin,
                    },
                    Effect::Close,
                ]
            }
            UseCurrentFilesEvent::Cancel => {
                self.op_gen += 1;
                let mut effects = Vec::new();
                if let UseCurrentFilesState::Sending { transfer_id, .. } = &self.state {
                    effects.push(Effect::CancelTransfer {
                        host: HostId::Remote(self.ctx.server_id.clone()),
                        transfer_id: transfer_id.clone(),
                    });
                }
                effects.push(Effect::Close);
                effects
            }
        }
    }
}
