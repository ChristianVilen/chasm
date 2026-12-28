use super::*;

pub(super) enum ActionTarget {
    Global,
    SessionLive(SessionId),
    SessionStored(SessionId),
}

impl ActionTarget {
    pub(super) fn session(&self) -> Option<SessionId> {
        match self {
            Self::Global => None,
            Self::SessionLive(session) | Self::SessionStored(session) => Some(*session),
        }
    }
}

/// The session an action targets and whether deciding it reads the actor.
pub(super) fn target(action: &Action) -> ActionTarget {
    match action {
        Action::Send { session, .. }
        | Action::SendReview { session, .. }
        | Action::Approve { session, .. }
        | Action::ApproveAlways { session, .. }
        | Action::Deny { session, .. }
        | Action::Answer { session, .. }
        | Action::Interrupt { session, .. }
        | Action::StopPrompt { session, .. }
        | Action::StopTask { session, .. }
        | Action::SetGoal { session, .. }
        | Action::MarkSeen { session, .. }
        | Action::MarkUnread { session }
        | Action::SendQueuedNow { session, .. }
        | Action::Snooze { session, .. }
        | Action::Archive { session, .. }
        | Action::StopAgent { session, .. }
        | Action::SetModel { session, .. }
        | Action::SetSpeed { session, .. }
        | Action::SetEffort { session, .. }
        | Action::Rewind { session, .. }
        | Action::DeleteSideChat { session } => ActionTarget::SessionLive(*session),
        Action::AddHeartbeat { session, .. }
        | Action::RemoveHeartbeat { session, .. }
        | Action::AddWatch { session, .. }
        | Action::PauseWatch { session, .. }
        | Action::ResumeWatch { session, .. }
        | Action::StopWatch { session, .. }
        | Action::SetDraft { session, .. }
        | Action::StashDraft { session, .. }
        | Action::RestoreStashed { session, .. }
        | Action::DropStashed { session, .. }
        | Action::Resend { session, .. }
        | Action::Discard { session, .. }
        | Action::EditQueued { session, .. }
        | Action::SetQueuedEdit { session, .. }
        | Action::SaveQueuedEdit { session, .. }
        | Action::CancelQueuedEdit { session, .. }
        | Action::RemoveQueued { session, .. }
        | Action::RestoreQueued { session, .. }
        | Action::MoveQueued { session, .. }
        | Action::Wake { session }
        | Action::UndoSnooze { session, .. }
        | Action::UndoArchive { session, .. }
        | Action::Restore { session }
        | Action::RenameSession { session, .. }
        | Action::SetHarness { session, .. }
        | Action::SetApprovals { session, .. }
        | Action::SetMode { session, .. }
        | Action::UndoRewind { session, .. } => ActionTarget::SessionStored(*session),
        Action::NewSession { .. }
        | Action::ForkSession { .. }
        | Action::StartSideChat { .. }
        | Action::ReopenSideChat { .. }
        | Action::HandOver { .. }
        | Action::CreateWorktree { .. }
        | Action::MoveSession { .. }
        | Action::RecreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RemoveMergedWorktree { .. }
        | Action::RemoveAnyway { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::SkipWorktreeStep { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. }
        | Action::UnlockWorktree { .. }
        | Action::SetWorktreeBase { .. }
        | Action::RebaseWorktree { .. }
        | Action::Git { .. }
        | Action::MergeWorktree { .. }
        | Action::OpenProject { .. }
        | Action::CreateProject { .. }
        | Action::DismissRunaway { .. }
        | Action::StopProcesses { .. }
        | Action::StopJob { .. }
        | Action::AddAutomation { .. }
        | Action::ChangeAutomation { .. }
        | Action::PauseAutomation { .. }
        | Action::RunAutomation { .. }
        | Action::DeleteAutomation { .. }
        | Action::UndoDeleteAutomation { .. }
        | Action::MarkAutomationRunSeen { .. }
        | Action::MarkAutomationNoticesTold { .. }
        | Action::StopAutomationRun { .. }
        | Action::ReportAutomation { .. }
        | Action::Device(_)
        | Action::SetUiState { .. }
        | Action::SetDisplayState { .. }
        | Action::KeepSidebarProjects { .. }
        | Action::MoveSidebarProject { .. }
        | Action::ListSidebarProject { .. }
        | Action::RenameProject { .. }
        | Action::SetProjectIcon { .. }
        | Action::MuteProject { .. }
        | Action::HideEnvHint { .. }
        | Action::SetGithubLevel { .. }
        | Action::MarkGithubSeen { .. }
        | Action::RemoveSidebarProject { .. }
        | Action::CloseProject { .. }
        | Action::SetActiveProfile { .. }
        | Action::MoveProjectProfile { .. }
        | Action::AssignPlaceProfile { .. }
        | Action::CreateShell { .. }
        | Action::EnsurePopup { .. }
        | Action::EnsureGlobalPopup { .. }
        | Action::RunPopup { .. }
        | Action::StartTerminal { .. }
        | Action::CloseTerminal { .. }
        | Action::ReopenTerminal { .. }
        | Action::DiscardUntouched {}
        | Action::DeleteHistory { .. }
        | Action::SetDefaultMode { .. }
        | Action::SetConfig { .. }
        | Action::AddProjectRoot { .. }
        | Action::RemoveProjectRoot { .. }
        | Action::StatusItem { .. }
        | Action::ArrangeStatusBar { .. }
        | Action::LeaveOutThreads { .. }
        | Action::LookedAtThreads { .. }
        | Action::ReadReview { .. }
        | Action::RecheckHarnesses {}
        | Action::LaunchRemote { .. }
        | Action::CancelLaunch { .. }
        | Action::Transfer { .. }
        | Action::Layout(_) => ActionTarget::Global,
    }
}

/// The work a detached action runs on a thread of its own.
pub(super) type DetachedWork =
    fn(&Arc<Shared>, ActionId, &Action) -> Result<Option<Created>, Rejection>;

/// How [`act`] carries out an action.
pub(super) enum Route<'a> {
    /// Detached, with the connection for canceling a queued merge.
    Land,
    /// [`crate::worktree::act`].
    Worktree,
    /// [`crate::remote_launch`]: durable idempotent launch / cancel.
    Launch,
    /// [`crate::history_delete::act`].
    DeleteHistory,
    OpenProject(&'a str),
    DismissRunaway {
        pid: i32,
        start_us: u64,
    },
    StopProcesses,
    /// Work that waits, so it runs through [`act_detached`].
    Detached(DetachedWork),
    /// Decided in one database transaction by [`execute`].
    Transactional,
}

/// Which path carries out `action`. Exhaustive, so a new action is placed
/// deliberately.
pub(super) fn route(action: &Action) -> Route<'_> {
    match action {
        Action::CreateWorktree { .. }
        | Action::MoveSession { .. }
        | Action::RecreateWorktree { .. }
        | Action::RestoreWorktree { .. }
        | Action::RemoveWorktree { .. }
        | Action::RemoveMergedWorktree { .. }
        | Action::RemoveAnyway { .. }
        | Action::RetryWorktreeOp { .. }
        | Action::ContinueWorktreeOp { .. }
        | Action::SkipWorktreeStep { .. }
        | Action::StopWorktreeOp { .. }
        | Action::DismissWorktreeOp { .. } => Route::Worktree,
        Action::RebaseWorktree {
            set_aside: Some(_), ..
        } => Route::Detached(crate::worktree::git::rebase),
        Action::UnlockWorktree { .. }
        | Action::RebaseWorktree { .. }
        | Action::MergeWorktree { .. } => Route::Land,
        Action::Git { .. } => Route::Detached(crate::worktree::git::act),
        Action::DeleteHistory { .. } => Route::DeleteHistory,
        Action::DeleteSideChat { .. } => Route::Detached(crate::side_chat::delete),
        Action::SetWorktreeBase { .. } => Route::Detached(crate::worktree::set_base),
        Action::OpenProject { path } => Route::OpenProject(path),
        Action::CreateProject { .. } => Route::Detached(create_project),
        Action::DismissRunaway { pid, start_us } => Route::DismissRunaway {
            pid: *pid,
            start_us: *start_us,
        },
        Action::StopProcesses { .. } => Route::StopProcesses,
        Action::AddAutomation { .. }
        | Action::ChangeAutomation { .. }
        | Action::PauseAutomation { .. }
        | Action::RunAutomation { .. }
        | Action::DeleteAutomation { .. }
        | Action::UndoDeleteAutomation { .. }
        | Action::MarkAutomationRunSeen { .. }
        | Action::MarkAutomationNoticesTold { .. }
        | Action::StopAutomationRun { .. }
        | Action::ReportAutomation { .. } => Route::Detached(crate::automation::act),
        Action::StopJob { .. } => Route::Detached(|shared, id, action| {
            crate::stop_job::stop(shared, id, action).map(|()| None)
        }),
        Action::Device(_) => Route::Detached(crate::devices::act),
        Action::MoveProjectProfile { .. } | Action::AssignPlaceProfile { .. } => {
            Route::Detached(|shared, id, action| {
                crate::ownership::act(shared, id, action).map(|()| None)
            })
        }
        Action::SetDefaultMode { .. } | Action::SetConfig { .. } => {
            Route::Detached(|shared, id, action| {
                crate::config::set(shared, id, action).map(|()| None)
            })
        }
        Action::AddProjectRoot { .. } | Action::RemoveProjectRoot { .. } => {
            Route::Detached(|shared, id, action| {
                crate::config::project_root(shared, id, action).map(|()| None)
            })
        }
        Action::StatusItem { .. } => Route::Detached(|shared, _, action| {
            crate::status_bar::act(shared, action).map(|()| None)
        }),
        Action::ArrangeStatusBar { .. } => Route::Detached(|shared, _, action| {
            crate::status_bar::arrange(shared, action).map(|()| None)
        }),
        Action::ReadReview { .. } => Route::Detached(|shared, _, action| {
            crate::review::read(shared, action);
            Ok(None)
        }),
        Action::RecheckHarnesses {} => Route::Detached(|shared, _, _| {
            crate::harness::recheck_logins(shared);
            shared.publish(GlobalMsg::Harnesses);
            Ok(None)
        }),
        Action::LaunchRemote { .. } | Action::CancelLaunch { .. } | Action::Transfer { .. } => {
            Route::Launch
        }
        Action::Send { .. }
        | Action::SendReview { .. }
        | Action::LeaveOutThreads { .. }
        | Action::LookedAtThreads { .. }
        | Action::AddHeartbeat { .. }
        | Action::RemoveHeartbeat { .. }
        | Action::AddWatch { .. }
        | Action::PauseWatch { .. }
        | Action::ResumeWatch { .. }
        | Action::StopWatch { .. }
        | Action::Approve { .. }
        | Action::ApproveAlways { .. }
        | Action::Deny { .. }
        | Action::Answer { .. }
        | Action::Interrupt { .. }
        | Action::StopPrompt { .. }
        | Action::StopTask { .. }
        | Action::SetGoal { .. }
        | Action::SetDraft { .. }
        | Action::StashDraft { .. }
        | Action::RestoreStashed { .. }
        | Action::DropStashed { .. }
        | Action::MarkSeen { .. }
        | Action::MarkUnread { .. }
        | Action::Resend { .. }
        | Action::Discard { .. }
        | Action::EditQueued { .. }
        | Action::SetQueuedEdit { .. }
        | Action::SaveQueuedEdit { .. }
        | Action::CancelQueuedEdit { .. }
        | Action::SendQueuedNow { .. }
        | Action::RemoveQueued { .. }
        | Action::RestoreQueued { .. }
        | Action::MoveQueued { .. }
        | Action::Snooze { .. }
        | Action::Wake { .. }
        | Action::UndoSnooze { .. }
        | Action::Archive { .. }
        | Action::StopAgent { .. }
        | Action::UndoArchive { .. }
        | Action::Restore { .. }
        | Action::RenameSession { .. }
        | Action::SetHarness { .. }
        | Action::SetApprovals { .. }
        | Action::SetModel { .. }
        | Action::SetMode { .. }
        | Action::SetSpeed { .. }
        | Action::SetEffort { .. }
        | Action::Rewind { .. }
        | Action::UndoRewind { .. }
        | Action::NewSession { .. }
        | Action::ForkSession { .. }
        | Action::StartSideChat { .. }
        | Action::ReopenSideChat { .. }
        | Action::HandOver { .. }
        | Action::SetUiState { .. }
        | Action::SetDisplayState { .. }
        | Action::KeepSidebarProjects { .. }
        | Action::MoveSidebarProject { .. }
        | Action::ListSidebarProject { .. }
        | Action::RenameProject { .. }
        | Action::SetProjectIcon { .. }
        | Action::MuteProject { .. }
        | Action::HideEnvHint { .. }
        | Action::SetGithubLevel { .. }
        | Action::MarkGithubSeen { .. }
        | Action::RemoveSidebarProject { .. }
        | Action::CloseProject { .. }
        | Action::SetActiveProfile { .. }
        | Action::CreateShell { .. }
        | Action::EnsurePopup { .. }
        | Action::EnsureGlobalPopup { .. }
        | Action::RunPopup { .. }
        | Action::StartTerminal { .. }
        | Action::CloseTerminal { .. }
        | Action::ReopenTerminal { .. }
        | Action::DiscardUntouched {}
        | Action::Layout(_) => Route::Transactional,
    }
}

/// The terminal whose row a terminal action's result may have changed.
pub(super) fn terminal_changed(action: &Action, result: &ActResult) -> Option<TerminalId> {
    match (action, result) {
        (
            Action::CreateShell { .. }
            | Action::EnsurePopup { .. }
            | Action::EnsureGlobalPopup { .. }
            | Action::RunPopup { .. }
            | Action::ReopenTerminal { .. },
            ActResult::Done {
                created: Some(Created::Terminal { terminal }),
                ..
            },
        )
        | (Action::CloseTerminal { terminal }, ActResult::Done { .. })
        | (
            Action::Layout(_),
            ActResult::Done {
                created:
                    Some(Created::Placed {
                        resource: Placed::Terminal { terminal, .. },
                        ..
                    }),
                ..
            },
        ) => Some(*terminal),
        _ => None,
    }
}

/// Whether the action made a terminal in a pane of its own.
pub(super) fn places_terminal(action: &Action, result: &ActResult) -> bool {
    matches!(
        (action, result),
        (
            Action::CreateShell { .. },
            ActResult::Done {
                created: Some(Created::Terminal { .. }),
                ..
            }
        ) | (
            Action::Layout(_),
            ActResult::Done {
                created: Some(Created::Placed {
                    resource: Placed::Terminal { .. },
                    ..
                }),
                ..
            }
        )
    )
}

/// Whether the action closed panes, and so the terminals they showed.
pub(super) fn closes_panes(action: &Action, result: &ActResult) -> bool {
    matches!(
        (action, result),
        (
            Action::Layout(LayoutAction::ClosePane { .. } | LayoutAction::CloseTab { .. })
                | Action::CloseProject { .. },
            ActResult::Done { .. }
        )
    )
}
