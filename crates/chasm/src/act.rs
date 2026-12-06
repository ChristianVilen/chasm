//! `chasm ctl act`: sends one action as a `Ctl` client and prints its
//! result as a JSON line, `{"action_id": …, "result": …}`. A rejected
//! action exits with failure. Sending the same `--action-id` again returns
//! the stored result.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use chasm_client::{ChannelConnector, Client, ConnState, Event, Events};
use chasm_core::channel::ChannelPaths;
use chasm_daemon::ctl::{self, Response};
use chasm_model::{ActionId, RequestId, RunSeq, SessionId, TaskId, TerminalId, TurnId};
use chasm_protocol::{
    ActResult, Action, DraftRev, ProjectId, QuestionAnswer, SendMode, ServerMsg, SnoozeUntil,
    Topic, TopicSnapshot, WorktreeRef,
};

/// How long to wait for the action's result.
const ACK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait for a worktree's: workmux and its hooks may take
/// minutes, and chasmd stops them after ten.
const WORKTREE_TIMEOUT: Duration = Duration::from_secs(11 * 60);

#[derive(Args)]
pub struct Act {
    /// The action's ID, for retrying one; a new one by default
    #[arg(long, global = true)]
    action_id: Option<ActionId>,
    #[command(subcommand)]
    action: Command,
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
    /// Mark the session seen up to turn `n` of `run`
    MarkSeen {
        session: SessionId,
        run: u32,
        n: u32,
    },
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
    /// Replace the app's stored UI state
    SetUiState { ui_state: String },
    /// Create a worktree on branch `name` with workmux, registering the
    /// project if needed
    NewWorktree {
        /// Any path in the project's repository
        #[arg(long)]
        project: std::path::PathBuf,
        name: String,
        /// Base for a new branch
        #[arg(long)]
        base: Option<String>,
        /// Start a session in the new worktree
        #[arg(long)]
        agent: bool,
        /// Queue this as the new session's first prompt; implies --agent
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Start a new shell in a worktree, registering its project if needed
    CreateShell(WorktreeArgs),
    /// Name the worktree's popup shell, starting one if it has none
    EnsurePopup(WorktreeArgs),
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
    /// transcript and draft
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

pub fn worktree(paths: &ChannelPaths, args: WorktreeArgs) -> Result<WorktreeRef> {
    let path = std::path::absolute(&args.worktree)?;
    let (project, path) = match args.project_id {
        // As git lists it, which keys what chasmd stores, while the
        // directory exists; a vanished worktree keeps the path given.
        Some(id) => (ProjectId(id), std::fs::canonicalize(&path).unwrap_or(path)),
        None => {
            let path = std::fs::canonicalize(&path)?;
            let request = ctl::Request::ProjectAdd { path: path.clone() };
            match ctl::request(paths, &request)? {
                Response::ProjectAdded { project_id, .. } => (ProjectId(project_id), path),
                Response::Error(e) => bail!("{e}"),
                other => bail!("unexpected response {other:?}"),
            }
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
            cwd: std::path::absolute(&cwd)?
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("the path is not UTF-8"))?
                .to_owned(),
            harness,
            project: None,
            resume,
            ask_approvals,
        },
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
        Command::MarkSeen { session, run, n } => Action::MarkSeen {
            session,
            turn: TurnId {
                run: RunSeq(run),
                n,
            },
        },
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
        Command::SetUiState { ui_state } => Action::SetUiState { ui_state },
        Command::CreateShell(args) => Action::CreateShell {
            worktree: worktree(paths, args)?,
        },
        Command::EnsurePopup(args) => Action::EnsurePopup {
            worktree: worktree(paths, args)?,
        },
        Command::CloseTerminal { terminal } => Action::CloseTerminal { terminal },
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
        Command::NewWorktree {
            project,
            name,
            base,
            agent,
            prompt,
        } => {
            let path = std::path::absolute(&project)?;
            let project = match ctl::request(paths, &ctl::Request::ProjectAdd { path })? {
                Response::ProjectAdded { project_id, .. } => ProjectId(project_id),
                Response::Error(e) => bail!("{e}"),
                other => bail!("unexpected response {other:?}"),
            };
            Action::CreateWorktree {
                project,
                name,
                base,
                prompt,
                agent,
            }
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
            Action::CreateWorktree { .. } => WORKTREE_TIMEOUT,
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
            match event {
                Event::ConnectFailed(e) => eprintln!("chasm: cannot connect: {e}"),
                Event::State(ConnState::Incompatible(why)) => {
                    bail!("{}", crate::incompatible(&why))
                }
                event => {
                    if let Some(found) = want(event) {
                        return Ok(found);
                    }
                }
            }
        }
    }
}
