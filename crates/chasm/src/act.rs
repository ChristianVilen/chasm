//! `chasm ctl act`: sends one action as a `Ctl` client and prints its
//! result as a JSON line, `{"action_id": …, "result": …}`. A rejected
//! action exits with failure. Sending the same `--action-id` again returns
//! the stored result.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use chasm_client::{ChannelConnector, Client, Event, Events};
use chasm_core::channel::ChannelPaths;
use chasm_daemon::ctl::{self, Response};
use chasm_model::{ActionId, RequestId, RunSeq, SessionId, TaskId, TerminalId, TurnId};
use chasm_protocol::{
    ActResult, Action, DraftRev, FetchBody, FetchError, FetchReq, ProjectId, QuestionAnswer,
    QueuePlace, SendMode, ServerMsg, SnoozeUntil, Topic, TopicSnapshot, WorktreeRef,
};

/// How long to wait for the action's result.
const ACK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait for a worktree operation's: each hook may take minutes,
/// and chasmd stops one after ten.
const WORKTREE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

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
        /// The agent it runs: claude, agy, pi or codex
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
    /// SESSION's conversation: claude, agy, pi or codex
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
    /// Ask a side question: answered in a read-only fork of the session,
    /// outside its transcript and context, and shown in its live state
    AskAside {
        session: SessionId,
        question: String,
    },
    /// Close the session's side question, keeping it briefly for an undo
    CloseAside { session: SessionId },
    /// Bring back the side question just closed
    UndoAside { session: SessionId },
    /// Send an uncertain or failed prompt again
    Resend { session: SessionId, intent: String },
    /// Drop an uncertain or failed prompt
    Discard { session: SessionId, intent: String },
    /// Move a queued prompt, named by the action that queued it, into the
    /// draft if its revision is still `--base-rev`
    EditQueued {
        session: SessionId,
        prompt: ActionId,
        #[arg(long)]
        base_rev: u64,
    },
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
    /// Create a worktree on branch `name`, as the project's .workmux.yaml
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
        /// The agent the session runs: claude, agy, pi or codex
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
        /// Leave processes chasm didn't start running in it
        #[arg(long, conflicts_with = "cleanup")]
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
    /// Run a failed or interrupted worktree operation again from the step
    /// it stopped at
    RetryWorktreeOp(OpRun),
    /// Skip the step a worktree creation stopped at and run the rest
    ContinueWorktreeOp(OpRun),
    /// Stop a worktree operation's running step
    StopWorktreeOp(OpRun),
    /// Forget a failed or interrupted worktree operation
    DismissWorktreeOp(OpRun),
    /// Start a new shell in a worktree, registering its project if needed
    CreateShell(WorktreeArgs),
    /// Name the worktree's popup shell, starting one if it has none
    EnsurePopup(WorktreeArgs),
    /// Rebase a worktree's branch onto its base, as the palette's "Rebase
    /// onto" does
    RebaseWorktree(WorktreeArgs),
    /// Merge a worktree's branch into its base, as the palette's "Merge
    /// into" does: rebased onto it if needed, then fast-forwarded in its
    /// checkout; the worktree stays
    MergeWorktree(WorktreeArgs),
    /// End a terminal's shell and close it
    CloseTerminal { terminal: TerminalId },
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
    /// Snooze a session until a time or until an urgent cause arises
    Snooze {
        session: SessionId,
        /// Wake at this time, in ms since the epoch
        #[arg(long, required_unless_present = "until_needed")]
        until_ms: Option<i64>,
        /// Wake only when an urgent cause arises
        #[arg(long, conflicts_with = "until_ms")]
        until_needed: bool,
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
    Settle { session: SessionId },
    /// Restore the session a settle action settled, if nothing ended it
    /// since
    UndoSettle {
        session: SessionId,
        /// The settle's action ID
        settle: ActionId,
    },
    /// Restore a settled session, in no pane, once its run has stopped
    Restore { session: SessionId },
    /// Make a session that never ran run another agent: claude, agy, pi or
    /// codex
    SetHarness {
        session: SessionId,
        harness: chasm_model::Harness,
    },
    /// Whether the session's agent asks before running commands and edits,
    /// from its next run on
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
        #[arg(value_parser = ["default", "acceptEdits", "plan", "bypassPermissions"])]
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
    match ctl::request(paths, &ctl::Request::ProjectOf { path })? {
        Response::ProjectIs { project_id } => Ok(ProjectId(project_id)),
        Response::Error(e) => bail!("{e}"),
        other => bail!(crate::unexpected("response", other)),
    }
}

pub fn worktree(paths: &ChannelPaths, args: WorktreeArgs) -> Result<WorktreeRef> {
    let path = std::path::absolute(&args.worktree)?;
    let (project, path) = match args.project_id {
        // As git lists it, which keys what chasmd stores, while the
        // directory exists; a vanished worktree keeps the path given.
        Some(id) => (ProjectId(id), std::fs::canonicalize(&path).unwrap_or(path)),
        None => {
            let path = std::fs::canonicalize(&path)?;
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
        },
        Command::ForkSession { session, at } => Action::ForkSession {
            session,
            // Item IDs are opaque; this is the one form they take on the wire.
            at: serde_json::from_value(serde_json::Value::String(at))?,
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
        },
        Command::Approve {
            session,
            run,
            request: r,
        } => Action::Approve {
            session,
            request: request(run, r),
        },
        Command::ApproveAlways {
            session,
            run,
            request: r,
        } => Action::ApproveAlways {
            session,
            request: request(run, r),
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
        Command::AskAside { session, question } => Action::AskAside { session, question },
        Command::CloseAside { session } => Action::CloseAside { session },
        Command::UndoAside { session } => Action::UndoAside { session },
        Command::Resend { session, intent } => Action::Resend {
            session,
            intent_id: intent,
        },
        Command::Discard { session, intent } => Action::Discard {
            session,
            intent_id: intent,
        },
        Command::EditQueued {
            session,
            prompt,
            base_rev,
        } => Action::EditQueued {
            session,
            prompt,
            base_rev: DraftRev(base_rev),
        },
        Command::SendQueuedNow { session, prompt } => Action::SendQueuedNow { session, prompt },
        Command::RemoveQueued { session, prompt } => Action::RemoveQueued { session, prompt },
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
        Command::RebaseWorktree(args) => Action::RebaseWorktree {
            worktree: worktree(paths, args)?,
        },
        Command::MergeWorktree(args) => Action::MergeWorktree {
            worktree: worktree(paths, args)?,
        },
        Command::CloseTerminal { terminal } => Action::CloseTerminal { terminal },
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
        } => Action::Snooze {
            session,
            until: match until_ms {
                Some(at_ms) => SnoozeUntil::Deadline { at_ms },
                None => SnoozeUntil::UntilNeeded {},
            },
        },
        Command::Wake { session } => Action::Wake { session },
        Command::UndoSnooze { session, snooze } => Action::UndoSnooze { session, snooze },
        Command::Settle { session } => Action::Settle { session },
        Command::UndoSettle { session, settle } => Action::UndoSettle { session, settle },
        Command::Restore { session } => Action::Restore { session },
        Command::SetHarness { session, harness } => Action::SetHarness { session, harness },
        Command::SetApprovals { session, mode } => Action::SetApprovals {
            session,
            mode: chasm_model::ApprovalMode::parse(&mode).expect("checked by clap"),
        },
        Command::SetModel { session, model } => Action::SetModel { session, model },
        Command::SetMode { session, mode } => Action::SetMode {
            session,
            mode: chasm_model::AgentMode::parse(&mode).expect("checked by clap"),
        },
        Command::SetEffort { session, effort } => Action::SetEffort { session, effort },
        Command::NewWorktree {
            project,
            name,
            base,
            pr,
            agent,
            prompt,
            harness,
        } => {
            let project = project_id(paths, &project)?;
            Action::CreateWorktree {
                project,
                name,
                base,
                pr,
                prompt,
                agent,
                harness,
                from: None,
                model: None,
                effort: None,
            }
        }
        Command::RemoveWorktree {
            worktree: args,
            token,
            delete_branch,
            allow_processes,
            cleanup,
        } => Action::RemoveWorktree {
            worktree: worktree(paths, args)?,
            token,
            delete_branch,
            policy: match cleanup {
                true => chasm_protocol::RemovalPolicy::Cleanup {},
                false => chasm_protocol::RemovalPolicy::Manual { allow_processes },
            },
        },
        Command::RestoreWorktree { project, snapshot } => Action::RestoreWorktree {
            project: project_id(paths, &project)?,
            snapshot,
        },
        Command::RetryWorktreeOp(OpRun { op, attempt }) => Action::RetryWorktreeOp { op, attempt },
        Command::ContinueWorktreeOp(OpRun { op, attempt }) => {
            Action::ContinueWorktreeOp { op, attempt }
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
    send(paths, id, action)
}

/// Sends `action` under `id` and prints its result; `false` if it was
/// rejected.
pub fn send(paths: &ChannelPaths, id: ActionId, action: Action) -> Result<bool> {
    print_result(id, ack(paths, id, action)?)
}

/// How long `chasm ctl fetch` waits for its answer.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// Fetches `what` and prints its body as JSON, or `{"error": …}`; `false`
/// if it failed.
pub fn fetch(paths: &ChannelPaths, what: FetchReq) -> Result<bool> {
    let answer = Conn::start(paths).first_fetch(what, FETCH_TIMEOUT)?;
    let ok = answer.is_ok();
    let line = match answer {
        Ok(body) => serde_json::to_value(body)?,
        Err(error) => serde_json::json!({ "error": error }),
    };
    println!("{line}");
    Ok(ok)
}

/// Prints `session`'s debug info, as lines or as JSON; `false` if chasmd
/// couldn't answer.
pub fn session_info(paths: &ChannelPaths, session: SessionId, json: bool) -> Result<bool> {
    let answer =
        Conn::start(paths).first_fetch(FetchReq::SessionInfo { session }, FETCH_TIMEOUT)?;
    match answer {
        Ok(FetchBody::SessionInfo { info }) if json => {
            println!("{}", serde_json::to_string_pretty(&info)?)
        }
        Ok(FetchBody::SessionInfo { info }) => print!("{}", info.to_lines()),
        Ok(other) => bail!(crate::unexpected("answer", other)),
        Err(chasm_protocol::FetchError::NotFound {}) => {
            eprintln!("chasmd has no session {session}");
            return Ok(false);
        }
        Err(error) => {
            eprintln!("chasmd couldn't answer: {}", serde_json::to_string(&error)?);
            return Ok(false);
        }
    }
    Ok(true)
}

/// Prints an action's result; `false` if it was rejected.
fn print_result(id: ActionId, result: ActResult) -> Result<bool> {
    let rejected = matches!(result, ActResult::Rejected { .. });
    println!(
        "{}",
        serde_json::json!({ "action_id": id, "result": result })
    );
    Ok(!rejected)
}

/// Sends `action` under `id` and returns its result.
pub fn ack(paths: &ChannelPaths, id: ActionId, action: Action) -> Result<ActResult> {
    Conn::start(paths).ack(id, action)
}

/// A client connection for a command's actions and snapshots, so a command
/// that needs several makes one connection.
pub struct Conn<'a> {
    paths: &'a ChannelPaths,
    client: Client,
    events: Events,
}

impl<'a> Conn<'a> {
    /// Starts connecting in the background.
    pub fn start(paths: &'a ChannelPaths) -> Self {
        let config = crate::config(paths);
        let (client, events) = Client::start(config, ChannelConnector::new(paths.clone(), false));
        Self {
            paths,
            client,
            events,
        }
    }

    /// Sends `action` under `id` and returns its result.
    pub fn ack(&self, id: ActionId, action: Action) -> Result<ActResult> {
        let timeout = match action {
            Action::CreateWorktree { .. }
            | Action::RestoreWorktree { .. }
            | Action::RemoveWorktree { .. }
            | Action::RetryWorktreeOp { .. }
            | Action::ContinueWorktreeOp { .. } => WORKTREE_TIMEOUT,
            _ => ACK_TIMEOUT,
        };
        self.client.act_with_id(id, action);
        self.wait(
            timeout,
            &format!("result for action {id}"),
            |event| match event {
                Event::Ack { action_id, result } if action_id == id => Some(result),
                _ => None,
            },
        )
    }

    /// Sends `action` under `id` and prints its result; `false` if it was
    /// rejected.
    pub fn send(&self, id: ActionId, action: Action) -> Result<bool> {
        print_result(id, self.ack(id, action)?)
    }

    /// Fetches `what` and returns its answer. A fetch fails unless
    /// connected, so this waits for the connection: call it before
    /// anything else on the connection.
    pub fn first_fetch(
        &self,
        what: FetchReq,
        timeout: Duration,
    ) -> Result<std::result::Result<FetchBody, FetchError>> {
        self.wait(timeout, "connection", |event| {
            matches!(event, Event::Welcome { .. }).then_some(())
        })?;
        let req = self.client.fetch(what);
        self.wait(timeout, "fetch result", |event| match event {
            Event::Fetched { req: r, body } if r == req => Some(body),
            _ => None,
        })
    }

    /// Forgets action `id`, unanswered: it isn't sent again on reconnect.
    pub fn discard(&self, id: ActionId) {
        self.client.discard(id);
    }

    /// Fetches `what` on a connection a fetch was answered on.
    pub fn fetch(
        &self,
        what: FetchReq,
        timeout: Duration,
    ) -> Result<std::result::Result<FetchBody, FetchError>> {
        let req = self.client.fetch(what);
        self.wait(timeout, "fetch result", |event| match event {
            Event::Fetched { req: r, body } if r == req => Some(body),
            _ => None,
        })
    }

    /// The first full snapshot of `topic`.
    pub fn first_snapshot(&self, topic: Topic, timeout: Duration) -> Result<TopicSnapshot> {
        let handle = self.client.subscribe(topic.clone());
        let snapshot = self.wait(
            timeout,
            &format!("{topic:?} snapshot"),
            |event| match event {
                Event::Topic {
                    handle: h,
                    msg: ServerMsg::Snapshot { body, .. },
                } if h == handle && !matches!(body, TopicSnapshot::Building { .. }) => Some(body),
                _ => None,
            },
        );
        self.client.unsubscribe(handle);
        snapshot
    }

    /// Takes events until `want` picks one, reporting connection failures,
    /// for up to `timeout`.
    fn wait<T>(
        &self,
        timeout: Duration,
        what: &str,
        mut want: impl FnMut(Event) -> Option<T>,
    ) -> Result<T> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(event) = self.events.recv_timeout(left) else {
                bail!("no {what} from chasmd on channel {}", self.paths.channel);
            };
            crate::connection_event(&event)?;
            if let Some(found) = want(event) {
                return Ok(found);
            }
        }
    }
}
