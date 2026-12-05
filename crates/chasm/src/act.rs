//! `chasm ctl act`: sends one action as a `Ctl` client and prints its
//! result as a JSON line, `{"action_id": …, "result": …}`. A rejected
//! action exits with failure. Sending the same `--action-id` again returns
//! the stored result.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use chasm_client::{ChannelConnector, Client, Config, Event};
use chasm_core::channel::ChannelPaths;
use chasm_model::{ActionId, RequestId, RunSeq, SessionId, TaskId, TurnId};
use chasm_protocol::{ActResult, Action, ClientKind, DraftRev, QuestionAnswer, SendMode};

/// How long to wait for the action's result.
const ACK_TIMEOUT: Duration = Duration::from_secs(30);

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
    /// Replace the app's stored UI state
    SetUiState { ui_state: String },
}

fn request(run: u32, provider: String) -> RequestId {
    RequestId {
        run: RunSeq(run),
        provider,
    }
}

fn action(command: Command) -> Result<Action> {
    Ok(match command {
        Command::NewSession { cwd } => Action::NewSession {
            cwd: std::path::absolute(&cwd)?
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("the path is not UTF-8"))?
                .to_owned(),
            project: None,
        },
        Command::Send {
            session,
            text,
            steer,
            draft_rev,
        } => Action::Send {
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
        Command::SetUiState { ui_state } => Action::SetUiState { ui_state },
    })
}

/// Sends the action and prints its result; `false` if it was rejected.
pub fn run(paths: &ChannelPaths, act: Act) -> Result<bool> {
    let action = action(act.action)?;
    let id = act.action_id.unwrap_or_else(chasm_client::new_action_id);
    let config = Config {
        channel: paths.channel.to_string(),
        kind: ClientKind::Ctl,
        build_id: chasm_build::BUILD_ID.to_owned(),
        build_seq: chasm_build::BUILD_SEQ,
    };
    let (client, events) = Client::start(config, ChannelConnector::new(paths.clone(), false));
    client.act_with_id(id, action);
    let deadline = Instant::now() + ACK_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(left) else {
            bail!(
                "no result for action {id} from chasmd on channel {}",
                paths.channel
            );
        };
        match event {
            Event::Ack { action_id, result } if action_id == id => {
                let rejected = matches!(result, ActResult::Rejected { .. });
                println!(
                    "{}",
                    serde_json::json!({ "action_id": id, "result": result })
                );
                return Ok(!rejected);
            }
            Event::ConnectFailed(e) => eprintln!("chasm: cannot connect: {e}"),
            _ => {}
        }
    }
}
