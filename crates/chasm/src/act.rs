//! `chasm ctl act`: sends one action as a `Ctl` client and prints its
//! result as a JSON line, `{"action_id": …, "result": …}`. A rejected
//! action exits with failure. Sending the same `--action-id` again returns
//! the stored result.

use anyhow::{Result, bail};
use chasm_client::ctl::{self, Response};
use chasm_core::channel::ChannelPaths;
use chasm_model::{ActionId, RequestId, RunSeq, SessionId, TaskId, TerminalId, TurnId};
use chasm_protocol::{
    ActResult, Action, DraftRev, FetchBody, FetchReq, MoveTarget, ProjectId, QuestionAnswer,
    QueuePlace, SendMode, SnoozeUntil, WorktreeRef,
};
use clap::{Args, Subcommand};

use crate::chasmd::Chasmd;

#[derive(Args)]
pub struct Act {
    /// The action's ID, for retrying one; a new one by default
    #[arg(long, global = true)]
    action_id: Option<ActionId>,
    #[command(subcommand)]
    action: Command,
}

/// A run of a worktree operation.
#[derive(Args)]
struct OpRun {
    op: ActionId,
    /// The run acted on, the row's `attempt`: refused once another took
    /// its place
    #[arg(long)]
    attempt: ActionId,
}

#[derive(Subcommand)]
enum Command {
    /// Allocate a session in a directory; its run starts on its first send
    NewSession {
        #[arg(long)]
        cwd: std::path::PathBuf,
        /// The agent it runs: claude, agy, pi, codex or opencode
        #[arg(long, default_value = "claude")]
        harness: chasm_model::Harness,
        /// A session ID of the harness its agent continues
        #[arg(long)]
        resume: Option<String>,
        /// Have the agent ask before it runs a tool (agy runs them without
        /// asking otherwise)
        #[arg(long)]
        ask_approvals: bool,
    },
    /// Start a session in the same directory that continues SESSION's
    /// conversation from its reply AT, an item ID
    ForkSession { session: SessionId, at: String },
    /// Start a session of harness TO in the same directory that carries on
    /// SESSION's conversation: claude, agy, pi, codex or opencode
    HandOver {
        session: SessionId,
        to: chasm_model::Harness,
    },
    /// Take SESSION back to before its prompt TO, an item ID: the prompt
    /// and what followed leave the conversation, and the prompt goes into
    /// the draft
    Rewind {
        session: SessionId,
        to: String,
        /// Put the worktree's files back to how they were before the
        /// prompt too
        #[arg(long)]
        files: bool,
    },
    /// Take back SESSION's rewind REWIND while no prompt was sent since
    UndoRewind {
        session: SessionId,
        rewind: ActionId,
    },
    /// Queue a prompt to run after the current turn, or steer the turn
    Send {
        session: SessionId,
        text: String,
        /// Write it into the running turn
        #[arg(long)]
        steer: bool,
        /// Clear the draft, if its revision is still this
        #[arg(long)]
        draft_rev: Option<u64>,
    },
    /// Allow a tool call request
    Approve {
        session: SessionId,
        run: u32,
        request: String,
        /// For a plan approval, the mode the agent carries the plan out in
        #[arg(long, value_parser = ["default", "acceptEdits", "auto", "bypassPermissions"])]
        mode: Option<String>,
    },
    /// Allow a tool call request, and calls the rules it offers match for
    /// the rest of the run
    ApproveAlways {
        session: SessionId,
        run: u32,
        request: String,
    },
    /// Deny a request
    Deny {
        session: SessionId,
        run: u32,
        request: String,
        #[arg(long)]
        message: Option<String>,
    },
    /// Answer a question request
    Answer {
        session: SessionId,
        run: u32,
        request: String,
        /// `<question>=<label>`, repeated; labels of one question joined
        /// by commas
        #[arg(long = "answer", required = true)]
        answers: Vec<String>,
    },
    /// Interrupt turn `n` of `run`, if it is still running
    Interrupt {
        session: SessionId,
        run: u32,
        n: u32,
    },
    /// Stop a running background task
    StopTask {
        session: SessionId,
        run: u32,
        task: String,
    },
    /// Replace the draft if its revision is still `--base-rev`
    SetDraft {
        session: SessionId,
        text: String,
        #[arg(long)]
        base_rev: u64,
    },
    /// Set text aside as the session's newest stashed draft, clearing the
    /// draft if its revision is still `--consumes-rev`
    StashDraft {
        session: SessionId,
        text: String,
        #[arg(long)]
        consumes_rev: Option<u64>,
    },
    /// Take a stashed draft, named by the action that stashed it, back into
    /// the draft if its revision is still `--base-rev`, stashing the draft
    /// in its place
    RestoreStashed {
        session: SessionId,
        stash: ActionId,
        #[arg(long)]
        base_rev: u64,
    },
    /// Delete a stashed draft
    DropStashed { session: SessionId, stash: ActionId },
    /// Mark the session seen up to turn `n` of `run`
    MarkSeen {
        session: SessionId,
        run: u32,
        n: u32,
    },
    /// Mark the session's latest, completed turn unseen again
    MarkUnread { session: SessionId },
    /// Name the session TITLE, over every other title it has; a blank
    /// TITLE drops the name
    RenameSession { session: SessionId, title: String },
    /// Name the project NAME in presentation surfaces; a blank NAME
    /// restores the directory-derived name
    RenameProject { project: String, name: String },
    /// Show the image at PATH as the project's icon, or the first letter of
    /// its name with `--letter`; with neither, an image from its repository
    SetProjectIcon {
        project: String,
        path: Option<std::path::PathBuf>,
        #[arg(long, conflicts_with = "path")]
        letter: bool,
    },
    /// Start a side chat of the session and ask it QUESTION: a session
    /// beside it that continues its conversation up to its last finished
    /// reply, placed beside its pane and selected. Without QUESTION it
    /// waits for its first prompt
    StartSideChat {
        session: SessionId,
        question: Option<String>,
    },
    /// Delete a side chat for good: its pane, run, rows and its own
    /// transcripts (to the Trash)
    DeleteSideChat { session: SessionId },
    /// Show a side chat whose pane was closed beside its parent again
    ReopenSideChat { session: SessionId },
    /// Send an uncertain or failed prompt again
    Resend { session: SessionId, intent: String },
    /// Drop an uncertain or failed prompt
    Discard { session: SessionId, intent: String },
    /// Open a queued prompt, named by the action that queued it, for
    /// editing. It and the prompts after it wait until the edit is saved or
    /// cancelled, or 10 minutes pass without a change
    EditQueued {
        session: SessionId,
        prompt: ActionId,
    },
    /// Keep the text of an edit, named by the action that opened it, without
    /// changing its prompt yet
    SetQueuedEdit {
        session: SessionId,
        edit: ActionId,
        text: String,
        #[arg(long)]
        base_rev: u64,
    },
    /// Give the prompt of an edit this text, in its place in the queue
    SaveQueuedEdit {
        session: SessionId,
        edit: ActionId,
        text: String,
        #[arg(long)]
        base_rev: u64,
    },
    /// End an edit and leave its prompt as it was
    CancelQueuedEdit { session: SessionId, edit: ActionId },
    /// Send a queued prompt next, steering the running turn
    SendQueuedNow {
        session: SessionId,
        prompt: ActionId,
    },
    /// Take a prompt off the queue
    RemoveQueued {
        session: SessionId,
        prompt: ActionId,
    },
    /// Put a prompt taken off the queue in the last day back in its place
    RestoreQueued {
        session: SessionId,
        prompt: ActionId,
    },
    /// Move a queued prompt to just before or after another queued prompt
    MoveQueued {
        session: SessionId,
        prompt: ActionId,
        /// The queued prompt it goes before
        anchor: ActionId,
        /// Put it after `anchor` instead
        #[arg(long)]
        after: bool,
    },
    /// Replace the app's stored UI state
    SetUiState { ui_state: String },
    /// Register the repository holding a path, as the app's project
    /// picker does, and print its project
    OpenProject { path: std::path::PathBuf },
    /// Create a worktree on branch `name`, as the project's .chasm.yaml
    /// configures, registering the project if needed
    NewWorktree {
        /// Any path in the project's repository
        #[arg(long)]
        project: std::path::PathBuf,
        #[arg(default_value = "")]
        name: String,
        /// Base for a new branch
        #[arg(long)]
        base: Option<String>,
        /// Check out this pull request (number or URL) instead, or open the
        /// worktree that has it
        #[arg(long, conflicts_with_all = ["name", "base"])]
        pr: Option<String>,
        /// Start a session in the new worktree
        #[arg(long)]
        agent: bool,
        /// Queue this as the new session's first prompt; implies --agent
        #[arg(long)]
        prompt: Option<String>,
        /// The agent the session runs: claude, agy, pi, codex or opencode
        #[arg(long, default_value = "claude")]
        harness: chasm_model::Harness,
    },
    /// Remove a worktree if it still matches the token of an inspection
    /// (`chasm ctl worktree inspect`), keeping a snapshot of it
    RemoveWorktree {
        #[command(flatten)]
        worktree: WorktreeArgs,
        #[arg(long)]
        token: String,
        /// Delete its branch too
        #[arg(long)]
        delete_branch: bool,
        /// Accepted for compatibility; does nothing
        #[arg(long, hide = true, conflicts_with = "cleanup")]
        allow_processes: bool,
        /// Refuse it if anything holds it, as cleanup does
        #[arg(long)]
        cleanup: bool,
    },
    /// Restore a removed worktree's snapshot as a new worktree
    RestoreWorktree {
        /// Any path in the project's repository
        #[arg(long)]
        project: std::path::PathBuf,
        /// The snapshot's ref, or its name under refs/chasm/removed/
        snapshot: String,
    },
    /// Move a session to another worktree of its project
    MoveSession {
        session: SessionId,
        /// A new branch, whose worktree is made for it
        #[arg(long, required_unless_present = "path", conflicts_with = "path")]
        branch: Option<String>,
        /// What the new branch starts from
        #[arg(long, requires = "branch")]
        base: Option<String>,
        /// The path of a worktree that is there
        #[arg(long)]
        path: Option<String>,
        /// Bring the uncommitted changes along to the new branch
        #[arg(long, requires = "branch")]
        with_changes: bool,
        /// Have its agent go on by itself once it has moved
        #[arg(long)]
        go_on: bool,
    },
    /// Run a failed or interrupted worktree operation again from the step
    /// it stopped at
    RetryWorktreeOp(OpRun),
    /// Skip the failed manual pre-remove hook. External resources may remain
    RemoveAnyway(OpRun),
    /// Skip the step a worktree creation stopped at and run the rest
    ContinueWorktreeOp(OpRun),
    /// End the running step of a worktree creation and run the rest
    SkipWorktreeStep(OpRun),
    /// Stop a worktree operation's running step. A creation still without
    /// its files is undone
    StopWorktreeOp(OpRun),
    /// Forget a failed or interrupted worktree operation
    DismissWorktreeOp(OpRun),
    /// Start a new shell in a worktree, registering its project if needed
    CreateShell(WorktreeArgs),
    /// Name the worktree's popup shell, starting one if it has none
    EnsurePopup(WorktreeArgs),
    /// Name a profile's global popup shell, starting one if it has none
    EnsureGlobalPopup {
        /// The profile; the active one if not given
        #[arg(long)]
        profile: Option<String>,
    },
    /// Rebase a worktree's branch onto its base, as the palette's "Rebase
    /// onto" does
    RebaseWorktree(WorktreeArgs),
    /// Merge a worktree's branch into its base, as the palette's "Merge
    /// into" does: rebased onto it if needed, then fast-forwarded in its
    /// checkout; the worktree stays
    MergeWorktree(WorktreeArgs),
    /// End a terminal's shell and close it
    CloseTerminal { terminal: TerminalId },
    /// Start a terminal that waits for its worktree's setup now
    StartTerminal { terminal: TerminalId },
    /// Start an interactive shell again in a pane whose terminal's run
    /// `run` ended, in the directory that run was last in
    ReopenTerminal {
        terminal: TerminalId,
        run: u32,
        /// Start in the terminal's worktree if that directory is gone
        #[arg(long)]
        fallback_to_worktree: bool,
    },
    /// Stop flagging a job as running away while its process runs; PID
    /// and START_US as `chasm ctl jobs` prints them
    DismissRunaway { pid: i32, start_us: u64 },
    /// Stop a job: an agent's command, a terminal's job or a process
    /// working in a worktree; PID and START_US as `chasm ctl jobs` prints
    /// them
    StopJob { pid: i32, start_us: u64 },
    /// Stop an idle agent's process to free its memory; its next prompt
    /// starts it again
    StopAgent {
        session: SessionId,
        /// Only if its live run is this one
        #[arg(long)]
        run: Option<u32>,
    },
    /// Snooze a session until a time, until an urgent cause arises or
    /// until it is woken
    Snooze {
        session: SessionId,
        /// Wake at this time, in ms since the epoch
        #[arg(long, required_unless_present_any = ["until_needed", "until_woken"])]
        until_ms: Option<i64>,
        /// Wake only when an urgent cause arises
        #[arg(long, conflicts_with = "until_ms")]
        until_needed: bool,
        /// Wake only with `wake`, whatever happens in the session
        #[arg(long, conflicts_with_all = ["until_ms", "until_needed"])]
        until_woken: bool,
    },
    /// End a session's snooze
    Wake { session: SessionId },
    /// End the snooze a snooze action began, if nothing ended it since
    UndoSnooze {
        session: SessionId,
        /// The snooze's action ID
        snooze: ActionId,
    },
    /// Archive a session: close its pane and stop its run, keeping its
    /// transcript and draft. A blank tab's session that was never sent
    /// anything and holds no draft is discarded instead
    Archive { session: SessionId },
    /// Restore a session only if the given archive action still applies
    UndoArchive {
        session: SessionId,
        /// The archive's action ID
        archive: ActionId,
    },
    /// Restore an archived session, in no pane, once its run has stopped
    Restore { session: SessionId },
    /// Make a session that never ran run another agent: claude, agy, pi, codex
    /// or opencode
    SetHarness {
        session: SessionId,
        harness: chasm_model::Harness,
    },
    /// Whether the session's agent asks before running commands and edits,
    /// from its next turn on (agy restarts to apply the change)
    SetApprovals {
        session: SessionId,
        #[arg(value_parser = ["ask", "skip"])]
        mode: String,
    },
    /// The model the session's agent uses from its next turn on, such as
    /// opus
    SetModel { session: SessionId, model: String },
    /// The mode the session's agent works in from its next turn on;
    /// bypassPermissions runs every tool without asking
    SetMode {
        session: SessionId,
        #[arg(value_parser = ["default", "acceptEdits", "plan", "auto", "bypassPermissions"])]
        mode: String,
    },
    /// The reasoning effort the session's agent uses from its next turn
    /// on, such as high
    SetEffort { session: SessionId, effort: String },
}

#[derive(Args)]
pub struct WorktreeArgs {
    /// The worktree's directory
    worktree: std::path::PathBuf,
    /// The worktree's project, taken as given: the worktree path isn't
    /// resolved, so it may name a directory that is gone
    #[arg(long)]
    project_id: Option<String>,
}

/// The project containing `path`, registering it if needed.
pub fn project_id(paths: &ChannelPaths, path: &std::path::Path) -> Result<ProjectId> {
    let path = std::path::absolute(path)?;
    let response = ctl::request(paths, &ctl::Request::ProjectOf { path });
    match crate::respond(paths, response)? {
        Response::ProjectIs { project_id } => Ok(ProjectId(project_id)),
        other => bail!(crate::unexpected("response", other)),
    }
}

pub fn worktree(paths: &ChannelPaths, args: WorktreeArgs) -> Result<WorktreeRef> {
    let path = std::path::absolute(&args.worktree)?;
    let (project, path) = match args.project_id {
        // As git lists it, which keys what chasmd stores, while the
        // directory exists; a vanished worktree keeps the path given.
        Some(id) => (
            ProjectId(id),
            chasm_core::os::canonicalize(&path).unwrap_or(path),
        ),
        None => {
            let path = chasm_core::os::canonicalize(&path)?;
            (project_id(paths, &path)?, path)
        }
    };
    let path = path
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("the path is not UTF-8"))?;
    Ok(WorktreeRef { project, path })
}

fn request(run: u32, provider: String) -> RequestId {
    RequestId {
        run: RunSeq(run),
        provider,
    }
}

fn action(paths: &ChannelPaths, command: Command) -> Result<Action> {
    Ok(match command {
        Command::NewSession {
            cwd,
            harness,
            resume,
            ask_approvals,
        } => Action::NewSession {
            parent: None,
            cwd: std::path::absolute(&cwd)?
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("the path is not UTF-8"))?
                .to_owned(),
            harness,
            resume,
            fork: false,
            ask_approvals,
            model: None,
            effort: None,
            mode: None,
            last_picked: false,
        },
        Command::ForkSession { session, at } => Action::ForkSession {
            session,
            // Item IDs are opaque; this is the one form they take on the wire.
            at: Some(serde_json::from_value(serde_json::Value::String(at))?),
        },
        Command::HandOver { session, to } => Action::HandOver { session, to },
        Command::Rewind { session, to, files } => Action::Rewind {
            session,
            to: serde_json::from_value(serde_json::Value::String(to))?,
            files,
        },
        Command::UndoRewind { session, rewind } => Action::UndoRewind { session, rewind },
        Command::Send {
            session,
            text,
            steer,
            draft_rev,
        } => Action::Send {
            attachments: Vec::new(),
            session,
            text,
            mode: if steer {
                SendMode::Steer
            } else {
                SendMode::Queue
            },
            consumes_draft_rev: draft_rev.map(DraftRev),
            from: None,
            no_report: false,
        },
        Command::Approve {
            session,
            run,
            request: r,
            mode,
        } => Action::Approve {
            session,
            request: request(run, r),
            mode: mode.map(|mode| chasm_model::AgentMode::parse(&mode).expect("checked by clap")),
            from: None,
            chat: None,
        },
        Command::ApproveAlways {
            session,
            run,
            request: r,
        } => Action::ApproveAlways {
            session,
            request: request(run, r),
            from: None,
        },
        Command::Deny {
            session,
            run,
            request: r,
            message,
        } => Action::Deny {
            session,
            request: request(run, r),
            message,
            from: None,
            chat: None,
        },
        Command::Answer {
            session,
            run,
            request: r,
            answers,
        } => Action::Answer {
            session,
            request: request(run, r),
            answers: answers
                .iter()
                .map(|a| {
                    let Some((question, labels)) = a.split_once('=') else {
                        bail!("--answer {a:?} is not <question>=<label>");
                    };
                    Ok(QuestionAnswer {
                        question: question.to_owned(),
                        labels: labels.split(',').map(str::to_owned).collect(),
                        text: None,
                    })
                })
                .collect::<Result<_>>()?,
            from: None,
        },
        Command::Interrupt { session, run, n } => Action::Interrupt {
            session,
            turn: TurnId {
                run: RunSeq(run),
                n,
            },
        },
        Command::StopTask { session, run, task } => Action::StopTask {
            session,
            run: RunSeq(run),
            task: TaskId(task),
        },
        Command::SetDraft {
            session,
            text,
            base_rev,
        } => Action::SetDraft {
            attachments: Vec::new(),
            session,
            text,
            base_rev: DraftRev(base_rev),
        },
        Command::StashDraft {
            session,
            text,
            consumes_rev,
        } => Action::StashDraft {
            session,
            text,
            attachments: Vec::new(),
            consumes_draft_rev: consumes_rev.map(DraftRev),
        },
        Command::RestoreStashed {
            session,
            stash,
            base_rev,
        } => Action::RestoreStashed {
            session,
            stash,
            base_rev: DraftRev(base_rev),
        },
        Command::DropStashed { session, stash } => Action::DropStashed { session, stash },
        Command::MarkSeen { session, run, n } => Action::MarkSeen {
            session,
            turn: Some(TurnId {
                run: RunSeq(run),
                n,
            }),
        },
        Command::MarkUnread { session } => Action::MarkUnread { session },
        Command::RenameSession { session, title } => Action::RenameSession { session, title },
        Command::RenameProject { project, name } => Action::RenameProject {
            project: ProjectId(project),
            name,
        },
        Command::SetProjectIcon {
            project,
            path,
            letter,
        } => Action::SetProjectIcon {
            project: ProjectId(project),
            icon: match path {
                Some(path) => Some(chasm_protocol::ProjectIcon::Image {
                    path: std::path::absolute(&path)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .into_owned(),
                }),
                None => letter.then_some(chasm_protocol::ProjectIcon::Letter {}),
            },
        },
        Command::StartSideChat { session, question } => Action::StartSideChat { session, question },
        Command::DeleteSideChat { session } => Action::DeleteSideChat { session },
        Command::ReopenSideChat { session } => Action::ReopenSideChat { session },
        Command::Resend { session, intent } => Action::Resend {
            session,
            intent_id: intent,
        },
        Command::Discard { session, intent } => Action::Discard {
            session,
            intent_id: intent,
        },
        Command::EditQueued { session, prompt } => Action::EditQueued { session, prompt },
        Command::SetQueuedEdit {
            session,
            edit,
            text,
            base_rev,
        } => Action::SetQueuedEdit {
            session,
            edit,
            text,
            attachments: Vec::new(),
            base_rev: DraftRev(base_rev),
        },
        Command::SaveQueuedEdit {
            session,
            edit,
            text,
            base_rev,
        } => Action::SaveQueuedEdit {
            session,
            edit,
            text,
            attachments: Vec::new(),
            base_rev: DraftRev(base_rev),
        },
        Command::CancelQueuedEdit { session, edit } => Action::CancelQueuedEdit { session, edit },
        Command::SendQueuedNow { session, prompt } => Action::SendQueuedNow { session, prompt },
        Command::RemoveQueued { session, prompt } => Action::RemoveQueued { session, prompt },
        Command::RestoreQueued { session, prompt } => Action::RestoreQueued { session, prompt },
        Command::MoveQueued {
            session,
            prompt,
            anchor,
            after,
        } => Action::MoveQueued {
            session,
            prompt,
            to: if after {
                QueuePlace::After(anchor)
            } else {
                QueuePlace::Before(anchor)
            },
        },
        Command::SetUiState { ui_state } => Action::SetUiState {
            ui_state,
            profile: None,
        },
        Command::OpenProject { path } => Action::OpenProject {
            path: std::path::absolute(&path)?
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("the path is not UTF-8"))?
                .to_owned(),
        },
        Command::CreateShell(args) => Action::CreateShell {
            worktree: worktree(paths, args)?,
        },
        Command::EnsurePopup(args) => Action::EnsurePopup {
            worktree: worktree(paths, args)?,
        },
        Command::EnsureGlobalPopup { profile } => Action::EnsureGlobalPopup { profile },
        Command::RebaseWorktree(args) => Action::RebaseWorktree {
            worktree: worktree(paths, args)?,
            onto: None,
            from: None,
            set_aside: None,
        },
        Command::MergeWorktree(args) => Action::MergeWorktree {
            wait: false,
            worktree: worktree(paths, args)?,
            into: None,
            rebase: None,
            no_verify: false,
            from: None,
            remove: false,
            rebase_busy: false,
        },
        Command::CloseTerminal { terminal } => Action::CloseTerminal { terminal },
        Command::StartTerminal { terminal } => Action::StartTerminal { terminal },
        Command::DismissRunaway { pid, start_us } => Action::DismissRunaway { pid, start_us },
        Command::StopJob { pid, start_us } => Action::StopJob { pid, start_us },
        Command::StopAgent { session, run } => Action::StopAgent {
            session,
            expected_run: run.map(RunSeq),
        },
        Command::ReopenTerminal {
            terminal,
            run,
            fallback_to_worktree,
        } => Action::ReopenTerminal {
            terminal,
            expected_run: RunSeq(run),
            fallback_to_worktree,
        },
        Command::Snooze {
            session,
            until_ms,
            until_needed: _,
            until_woken,
        } => Action::Snooze {
            session,
            until: match until_ms {
                Some(at_ms) => SnoozeUntil::Deadline { at_ms },
                None if until_woken => SnoozeUntil::UntilWoken {},
                None => SnoozeUntil::UntilNeeded {},
            },
        },
        Command::Wake { session } => Action::Wake { session },
        Command::UndoSnooze { session, snooze } => Action::UndoSnooze { session, snooze },
        Command::Archive { session } => Action::Archive {
            session,
            force: false,
        },
        Command::UndoArchive { session, archive } => Action::UndoArchive { session, archive },
        Command::Restore { session } => Action::Restore { session },
        Command::SetHarness { session, harness } => Action::SetHarness { session, harness },
        Command::SetApprovals { session, mode } => Action::SetApprovals {
            session,
            mode: chasm_model::ApprovalMode::parse(&mode).expect("checked by clap"),
        },
        Command::SetModel { session, model } => Action::SetModel {
            session,
            model,
            picked: false,
        },
        Command::SetMode { session, mode } => Action::SetMode {
            session,
            mode: chasm_model::AgentMode::parse(&mode).expect("checked by clap"),
        },
        Command::SetEffort { session, effort } => Action::SetEffort {
            session,
            effort,
            picked: false,
        },
        Command::NewWorktree {
            project,
            name,
            base,
            pr,
            agent,
            prompt,
            harness,
        } => {
            let dir = if project.is_file() {
                std::path::absolute(&project)?.parent().unwrap().to_owned()
            } else {
                project.clone()
            };
            let start = Some(
                chasm_core::os::canonicalize(&dir)?
                    .to_string_lossy()
                    .into_owned(),
            );
            let project = project_id(paths, &project)?;
            Action::CreateWorktree {
                start,
                project,
                name,
                base,
                pr,
                prompt,
                attachments: Vec::new(),
                agent,
                harness,
                from: None,
                model: None,
                effort: None,
                issue: None,
                issue_title: None,
                mode: None,
                last_picked: false,
            }
        }
        Command::RemoveWorktree {
            worktree: args,
            token,
            delete_branch,
            allow_processes: _,
            cleanup,
        } => Action::RemoveWorktree {
            worktree: worktree(paths, args)?,
            token,
            delete_branch,
            policy: match cleanup {
                true => chasm_protocol::RemovalPolicy::Cleanup {},
                false => chasm_protocol::RemovalPolicy::Manual {},
            },
        },
        Command::RestoreWorktree { project, snapshot } => Action::RestoreWorktree {
            project: project_id(paths, &project)?,
            snapshot,
        },
        Command::MoveSession {
            session,
            branch,
            base,
            path,
            with_changes,
            go_on,
        } => Action::MoveSession {
            session,
            to: match (branch, path) {
                (Some(name), _) => MoveTarget::NewBranch { name, base },
                (None, Some(path)) => MoveTarget::Worktree { path },
                (None, None) => bail!("name a branch or a path"),
            },
            with_changes,
            go_on,
        },
        Command::RemoveAnyway(OpRun { op, attempt }) => Action::RemoveAnyway { op, attempt },
        Command::RetryWorktreeOp(OpRun { op, attempt }) => Action::RetryWorktreeOp { op, attempt },
        Command::ContinueWorktreeOp(OpRun { op, attempt }) => {
            Action::ContinueWorktreeOp { op, attempt }
        }
        Command::SkipWorktreeStep(OpRun { op, attempt }) => {
            Action::SkipWorktreeStep { op, attempt }
        }
        Command::StopWorktreeOp(OpRun { op, attempt }) => Action::StopWorktreeOp { op, attempt },
        Command::DismissWorktreeOp(OpRun { op, attempt }) => {
            Action::DismissWorktreeOp { op, attempt }
        }
    })
}

/// Sends the action and prints its result; `false` if it was rejected.
pub fn run(paths: &ChannelPaths, act: Act) -> Result<bool> {
    let action = action(paths, act.action)?;
    let id = act.action_id.unwrap_or_else(chasm_client::new_action_id);
    Chasmd::connect(paths)?.send(id, action)
}

/// Fetches `what` and prints its body as JSON, or `{"error": …}`; `false`
/// if it failed.
pub fn fetch(paths: &ChannelPaths, what: FetchReq) -> Result<bool> {
    let answer = Chasmd::connect(paths)?.fetch(what)?;
    let ok = answer.is_ok();
    let line = match answer {
        Ok(body) => chasm_protocol::wire::to_json_string(&body)?,
        Err(error) => format!(
            r#"{{"error":{}}}"#,
            chasm_protocol::wire::to_json_string(&error)?
        ),
    };
    println!("{line}");
    Ok(ok)
}

/// Prints `session`'s debug info, as lines or as JSON; `false` if chasmd
/// couldn't answer.
pub fn session_info(paths: &ChannelPaths, session: SessionId, json: bool) -> Result<bool> {
    let answer = Chasmd::connect(paths)?.fetch(FetchReq::SessionInfo { session })?;
    match answer {
        Ok(FetchBody::SessionInfo { info }) if json => {
            println!(
                "{}",
                chasm_protocol::wire::to_json_string_pretty(info.as_ref())?
            )
        }
        Ok(FetchBody::SessionInfo { info }) => print!("{}", info.to_lines()),
        Ok(other) => bail!(crate::unexpected("answer", other)),
        Err(chasm_protocol::FetchError::NotFound {}) => {
            eprintln!("chasmd has no session {session}");
            return Ok(false);
        }
        Err(error) => {
            eprintln!(
                "chasmd couldn't answer: {}",
                chasm_protocol::wire::to_json_string(&error)?
            );
            return Ok(false);
        }
    }
    Ok(true)
}

/// Sends `action` under `id` and returns its result.
pub fn ack(paths: &ChannelPaths, id: ActionId, action: Action) -> Result<ActResult> {
    Chasmd::connect(paths)?.act_with_id(id, action)
}

/// How many times a layout action retries on [`chasm_protocol::Rejection::LayoutConflict`].
pub const LAYOUT_CONFLICT_RETRIES: usize = 5;

/// Sends a layout action built from `base_rev`, retrying up to
/// [`LAYOUT_CONFLICT_RETRIES`] times when chasmd rejects it with
/// [`chasm_protocol::Rejection::LayoutConflict`] and `retry_on_conflict` is
/// `true`. Returns the `ActionId` and final [`ActResult`].
pub fn ack_layout(
    paths: &ChannelPaths,
    mut base_rev: Option<chasm_protocol::layout::LayoutRev>,
    retry_on_conflict: bool,
    mut build: impl FnMut(Option<chasm_protocol::layout::LayoutRev>) -> Action,
) -> Result<(ActionId, ActResult)> {
    let mut retries = if retry_on_conflict {
        LAYOUT_CONFLICT_RETRIES
    } else {
        0
    };
    loop {
        let id = chasm_client::new_action_id();
        // A lost result is retried under the same ID inside `ack`, so the
        // action never runs twice; only a stored conflict gets a new one.
        match ack(paths, id, build(base_rev))? {
            ActResult::Rejected {
                reason: chasm_protocol::Rejection::LayoutConflict { current },
            } if retries > 0 => {
                retries -= 1;
                base_rev = current;
            }
            other => return Ok((id, other)),
        }
    }
}
