//! `chasm agent`: list, read, message, wait on, start and control agent
//! sessions, by the addresses of [`address`], for the user's external
//! agents (a voice assistant) and for agents chasm runs alike.
//!
//! An agent chasm runs has its own session as `CHASM_SESSION`: `list` marks
//! it, and a prompt it sends names it as the sender.

use std::io::Read as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Args, Subcommand};
use chasm_client::ctl::{self, Response};
use chasm_core::channel::ChannelPaths;
use chasm_core::clock::now_ms;
use chasm_model::{ActionId, Harness, RequestId, SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, BusyReason, Created, FetchBody, FetchError, FetchReq, LiveSnapshot,
    ProjectId, QuestionAnswer, Rejection, SendMode, TimelineRow, Topic, TopicSnapshot, WorktreeRef,
};

pub mod address;
pub mod digest;
mod heartbeat;
mod list;
mod remove;
mod review;
mod start;
mod wait;

pub use remove::RemoveOpts;

use crate::chasmd::Chasmd;
use address::{Agent, Agents};
use wait::Outcome;

/// Names, in an agent run's environment, the session it belongs to.
pub const SESSION_ENV: &str = chasm_core::SESSION_ENV;

#[derive(Args)]
pub struct AgentCmd {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Wait {
    /// Wait until the agent's turn ends, it needs you, or its run fails,
    /// then print what `read` prints. Exits 0 when done, 3 when it needs
    /// you, 4 when it failed, 5 on timeout
    #[arg(long)]
    wait: bool,
    /// How long `--wait` waits, such as 90s, 10m or 1h; 0 waits for good
    #[arg(long, default_value = "10m", value_parser = parse_duration)]
    timeout: Duration,
}

#[derive(Subcommand)]
enum Command {
    /// List agents: title, status, last activity and address, by
    /// project, those that need you first
    List {
        /// Only this project's agents, by name
        #[arg(long)]
        project: Option<String>,
        /// Only the agents of your worktree: CHASM_WORKTREE, else the one
        /// holding the current directory
        #[arg(long)]
        here: bool,
        /// Only the agents you started (`chasm agent new` from your
        /// session, CHASM_SESSION), wherever they work
        #[arg(long)]
        children: bool,
        /// Archived agents too
        #[arg(long)]
        archived: bool,
        /// One JSON object per agent, with its parent, model and effort
        #[arg(long)]
        json: bool,
    },
    /// Print an agent's status, open requests, latest prompt and reply,
    /// without tool calls unless --tools. A run of heartbeat wakes before
    /// the latest turn folds into one entry. Marks nothing seen
    Read {
        agent: String,
        /// How many of the latest turns to show; a folded run of heartbeat
        /// wakes counts as one
        #[arg(long, default_value_t = 1)]
        turns: usize,
        /// Show tool calls, one line each
        #[arg(long)]
        tools: bool,
        /// Show each heartbeat wake as its own turn
        #[arg(long)]
        heartbeats: bool,
        #[arg(long)]
        json: bool,
    },
    /// Send an agent a prompt. From another agent (CHASM_SESSION) it goes
    /// into the receiver's running turn; otherwise it is queued after it.
    /// The receiver's turn that takes it is reported back to the sending
    /// agent when it ends
    Send {
        agent: String,
        /// The prompt; else --file, else stdin
        text: Option<String>,
        /// Read the prompt from this file
        #[arg(long, conflicts_with = "text")]
        file: Option<PathBuf>,
        /// Send it into the running turn instead of queueing it
        #[arg(long, conflicts_with_all = ["interrupt", "queue"])]
        steer: bool,
        /// Queue it after the running turn, also from another agent
        #[arg(long, conflicts_with = "interrupt")]
        queue: bool,
        /// Interrupt the running turn, then send
        #[arg(long)]
        interrupt: bool,
        #[command(flatten)]
        wait: Wait,
        #[arg(long)]
        json: bool,
    },
    /// Wait until an agent's turn ends, it needs you, or its run fails,
    /// then print what `read` prints. Exits 0 when done, 3 when it needs
    /// you, 4 when it failed, 5 on timeout. From an agent (CHASM_SESSION),
    /// also returns once another agent's message or a report reaches it,
    /// exiting 6
    Wait {
        #[arg(required = true)]
        agents: Vec<String>,
        /// Wait for every agent, not just the first to stop
        #[arg(long)]
        all: bool,
        /// Such as 90s, 10m or 1h; 0 waits for good
        #[arg(long, default_value = "10m", value_parser = parse_duration)]
        timeout: Duration,
        #[arg(long)]
        json: bool,
    },
    /// Start an agent and send it its first prompt, printing its address
    New {
        /// The prompt; else --file, else stdin
        prompt: Option<String>,
        /// Read the prompt from this file
        #[arg(long, conflicts_with = "prompt")]
        file: Option<PathBuf>,
        /// Create a worktree on this new branch for it, running the
        /// project's .workmux.yaml hooks
        #[arg(long, conflicts_with = "worktree", group = "create")]
        branch: Option<String>,
        /// Create a worktree for this GitHub pull request instead (a
        /// number, #number or URL): its head branch, based on its base.
        /// Starts in the pull request's worktree if there is one already
        #[arg(long, conflicts_with = "worktree", group = "create")]
        pr: Option<String>,
        /// Start it in this existing worktree, by handle or path; by
        /// default CHASM_WORKTREE, else the one holding the current
        /// directory
        #[arg(long)]
        worktree: Option<String>,
        /// The project --branch or --pr creates the worktree in, by name
        #[arg(long, requires = "create")]
        project: Option<String>,
        /// The revision --branch branches from, such as a branch,
        /// origin/main or another worktree's branch; by default the
        /// project's base_branch, else the current branch
        #[arg(long, requires = "branch")]
        base: Option<String>,
        /// Start it as this preset of `agents.presets` in the config file:
        /// a harness, model and effort the flags below override
        #[arg(short = 'a', long = "agent")]
        preset: Option<String>,
        /// The agent: claude, agy, pi or codex. By default the preset's,
        /// else that of the agent session running this command
        /// (CHASM_SESSION), else `agents.default_harness`, else claude
        #[arg(long)]
        harness: Option<Harness>,
        /// The model its first turn runs on, one the harness lists. By
        /// default the preset's, else the harness's own, as its settings
        /// name it: never the calling session's
        #[arg(long)]
        model: Option<String>,
        /// The effort its first turn takes, one the harness lists; by
        /// default as for --model
        #[arg(long)]
        effort: Option<String>,
        /// Start it as a session of its own, for the user to continue,
        /// rather than as your worker: its turns aren't reported back to
        /// you and it isn't your child. Changes nothing outside an agent
        /// session (CHASM_SESSION)
        #[arg(long)]
        detach: bool,
        #[command(flatten)]
        wait: Wait,
        #[arg(long)]
        json: bool,
    },
    /// Allow the tool call an agent waits on
    Approve {
        agent: String,
        /// Allow calls like it from now on too, where the agent offers it
        #[arg(long)]
        always: bool,
        /// Which open request, as `read` numbers them
        #[arg(long)]
        request: Option<usize>,
    },
    /// Deny the request an agent waits on
    Deny {
        agent: String,
        /// Told to the agent
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        request: Option<usize>,
    },
    /// Answer the question an agent asks: one choice per question, an
    /// option's number or label, comma-separated where several are
    /// allowed, or free text
    Answer {
        agent: String,
        #[arg(required = true)]
        choices: Vec<String>,
        #[arg(long)]
        request: Option<usize>,
    },
    /// Stop an agent's running turn
    Interrupt { agent: String },
    /// Archive an agent, as the app does: it leaves the list and its run
    /// stops; restore brings it back
    Archive {
        agent: String,
        /// Interrupt its running turn first
        #[arg(long)]
        force: bool,
    },
    /// Bring an archived agent back
    Restore { agent: String },
    /// Continue an agent's conversation in another harness: a new agent
    /// in the same worktree whose first prompt carries the conversation so
    /// far. The agent handed over is left as it is. Prints the new agent's
    /// address
    #[command(
        mut_arg("wait", |a| a.requires("text")),
        mut_arg("timeout", |a| a.requires("text"))
    )]
    Handoff {
        agent: String,
        /// The harness to continue in: claude, agy, pi or codex
        #[arg(long)]
        to: Harness,
        /// Send the new agent this first prompt
        text: Option<String>,
        /// Interrupt the agent's running turn first
        #[arg(long)]
        force: bool,
        /// Archive the agent handed over once the new one exists
        #[arg(long)]
        archive: bool,
        #[command(flatten)]
        wait: Wait,
        #[arg(long)]
        json: bool,
    },
    /// Remove an agent's worktree as the app's "Remove worktree…" does, and
    /// its branch unless --keep-branch: its agents are archived and its
    /// terminals closed, and a snapshot keeps its work for 30 days. Prints
    /// what it would lose and stop, and stops there unless --yes or there
    /// is nothing
    Remove {
        /// An agent, or a worktree by handle or path
        agent: String,
        #[command(flatten)]
        opts: RemoveOpts,
    },
    /// Have chasm wake an agent later: once (a wake-up) or every so often,
    /// instead of sleeping inside your turn
    Heartbeat {
        #[command(subcommand)]
        command: heartbeat::HeartbeatCmd,
    },
    /// Continue an ended session: an agent, or a past session of any
    /// harness by the `<harness>:<id>` ref `chasm history search` prints
    Resume {
        #[arg(value_name = "REF")]
        reference: String,
    },
}

/// Parses `90s`, `10m`, `1h` or plain seconds; refuses one too long for
/// a [`deadline`].
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let (n, unit) = match s.find(|c: char| !c.is_ascii_digit()) {
        Some(i) => s.split_at(i),
        None => (s, "s"),
    };
    let n: u64 = n
        .parse()
        .map_err(|e: std::num::ParseIntError| match e.kind() {
            std::num::IntErrorKind::PosOverflow => format!("{s:?} is too long"),
            _ => format!("{s:?} is not a duration"),
        })?;
    let unit: u64 = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(format!("{s:?} is not a duration: use s, m, h or d")),
    };
    let duration = n.checked_mul(unit).map(Duration::from_secs);
    match duration.map(|d| (d, deadline(d))) {
        Some((d, Ok(_))) => Ok(d),
        _ => Err(format!("{s:?} is too long")),
    }
}

/// The calling agent's own session, if chasm runs it.
pub(crate) fn me() -> Option<SessionId> {
    std::env::var(SESSION_ENV).ok()?.parse().ok()
}

/// A command's connection and the agents as of its start.
pub struct Ctx<'a> {
    pub paths: &'a ChannelPaths,
    pub chasmd: Chasmd<'a>,
    pub agents: Agents,
}

impl<'a> Ctx<'a> {
    pub fn connect(paths: &'a ChannelPaths) -> Result<Self> {
        let mut chasmd = Chasmd::connect(paths)?;
        let agents = Agents::of(&chasmd.index()?);
        Ok(Self {
            paths,
            chasmd,
            agents,
        })
    }

    /// Reads the agents again.
    pub fn refresh(&mut self) -> Result<()> {
        self.agents = Agents::of(&self.chasmd.index()?);
        Ok(())
    }

    pub fn resolve(&self, input: &str) -> Result<Agent> {
        Ok(self.agents.resolve(input)?.clone())
    }

    pub fn agent(&self, id: SessionId) -> Result<Agent> {
        self.agents
            .agents
            .iter()
            .find(|a| a.id() == id)
            .cloned()
            .ok_or_else(|| anyhow!("chasmd doesn't list session {id}"))
    }

    pub fn live(&mut self, session: SessionId) -> Result<LiveSnapshot> {
        match self.chasmd.snapshot(Topic::Live { session })? {
            TopicSnapshot::Live { live } => Ok(*live),
            other => bail!(crate::unexpected("Live snapshot", other)),
        }
    }

    /// The session's last `tail` main-scope rows.
    pub fn rows(&mut self, session: SessionId, tail: u32) -> Result<Vec<TimelineRow>> {
        match self.chasmd.fetch(FetchReq::Peek {
            session,
            tail,
            preview: false,
        })? {
            Ok(FetchBody::Peek { rows, .. }) => Ok(rows),
            Ok(other) => bail!(crate::unexpected("fetch result", other)),
            Err(FetchError::NotFound {}) => bail!("no session {session}"),
            Err(e) => bail!("cannot read session {session}: {e:?}"),
        }
    }

    /// Sends `action`, failing with its rejection.
    pub(crate) fn act(&mut self, action: Action) -> Result<Option<Created>> {
        match self.chasmd.act(action)? {
            ActResult::Done { created, .. } => Ok(created),
            ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
        }
    }

    /// Prints the agent's digest.
    pub fn print_digest(&mut self, agent: &Agent, shown: digest::Shown, json: bool) -> Result<()> {
        if json {
            println!("{}", self.digest_json(agent, shown.turns)?);
            return Ok(());
        }
        let live = self.live(agent.id()).ok();
        let tail = (shown.turns.max(1) * 300).min(2000) as u32;
        let rows = self.rows(agent.id(), tail)?;
        let text = digest::text(&self.agents, agent, live.as_ref(), &rows, shown, now_ms());
        print!("{text}");
        Ok(())
    }

    /// The agent's digest as `--json` prints it.
    fn digest_json(&mut self, agent: &Agent, turns: usize) -> Result<serde_json::Value> {
        let live = self.live(agent.id()).ok();
        let tail = (turns.max(1) * 300).min(2000) as u32;
        let rows = self.rows(agent.id(), tail)?;
        Ok(digest::json(agent, live.as_ref(), &rows, turns, now_ms()))
    }

    /// The harness of the agent session running this command
    /// (CHASM_SESSION); `None` outside an agent session.
    fn caller(&self) -> Option<Harness> {
        Some(self.agent(me()?).ok()?.summary.harness)
    }

    /// The worktree the caller works in: CHASM_WORKTREE, else the one
    /// holding the current directory.
    fn here(&self) -> Result<WorktreeRef> {
        let worktree = std::env::var_os(chasm_core::WORKTREE_ENV)
            .filter(|w| !w.is_empty())
            .map(PathBuf::from);
        let request = ctl::Request::ResolveTarget {
            worktree,
            caller: std::env::current_dir()?,
            launch: None,
        };
        match crate::request(self.paths, request)? {
            Response::TargetResolved { worktree, .. } => Ok(worktree),
            other => bail!(crate::unexpected("response", other)),
        }
    }
}

/// What a rejected action means for the caller.
pub fn rejection(reason: &Rejection) -> String {
    match reason {
        Rejection::NotReady {} => "chasmd is still starting; try again".to_owned(),
        Rejection::DaemonFailed {} => {
            "chasmd hit errors and needs a restart: `chasm ctl restart`".to_owned()
        }
        Rejection::InProgress {} => "it is still under way; try again once it is done".to_owned(),
        Rejection::RunUnavailable {} => "the agent's run can't take it now; try again".to_owned(),
        Rejection::NotFound {} => "not found: the request or agent is gone".to_owned(),
        Rejection::AlreadyResolved {} => "already answered or done".to_owned(),
        Rejection::Expired {} => "the request's run has ended".to_owned(),
        Rejection::NotCurrentTurn {} => "that turn has already ended".to_owned(),
        Rejection::UnsupportedRequest {} => {
            "the agent waits on a request chasm can't answer: deny it or interrupt".to_owned()
        }
        Rejection::Unsupported {} => "the agent's harness doesn't support that".to_owned(),
        Rejection::BadAttachment { reason } | Rejection::BadHeartbeat { reason } => reason.clone(),
        Rejection::HarnessUnavailable { harness, reason } => {
            format!("chasm can't run {}: {reason}", harness.as_str())
        }
        Rejection::Archived {} => "the agent is archived; `chasm agent restore` it first".to_owned(),
        Rejection::Busy { reason } => match reason {
            BusyReason::Turn {} => "the agent is working; --force interrupts it".to_owned(),
            BusyReason::Request {} => "the agent waits on a request".to_owned(),
            BusyReason::Prompt {} => "the agent has prompts queued or on their way".to_owned(),
            BusyReason::Task {} => "a background task the agent started is running".to_owned(),
            BusyReason::AlreadyRan {} => {
                "the agent has already run, so it can't change this".to_owned()
            }
        },
        Rejection::StopPending {} => "the agent's run is still stopping; try again".to_owned(),
        Rejection::WorktreeFailed(failure) => {
            let mut message = failure.message.clone();
            if !failure.output.trim().is_empty() {
                message += "\n";
                message += failure.output.trim_end();
            }
            message
        }
        Rejection::WorktreeChanged { changes, .. } => {
            format!("the worktree changed meanwhile: {}", changes.join(", "))
        }
        Rejection::WorktreeBusy {} => "another worktree operation is running".to_owned(),
        Rejection::CannotHandOver { reason } => format!("can't hand it over: {reason}"),
        Rejection::Internal { message } => message.clone(),
        other => format!("{other:?}"),
    }
}

pub fn run(paths: &ChannelPaths, cmd: AgentCmd) -> Result<ExitCode> {
    let mut ctx = Ctx::connect(paths)?;
    match cmd.command {
        Command::List {
            project,
            here,
            children,
            archived,
            json,
        } => list::run(
            &mut ctx,
            list::Filter {
                project,
                here,
                children,
                archived,
            },
            json,
        )?,
        Command::Read {
            agent,
            turns,
            tools,
            heartbeats,
            json,
        } => {
            let agent = ctx.resolve(&agent)?;
            let shown = digest::Shown {
                turns,
                tools,
                heartbeats,
            };
            ctx.print_digest(&agent, shown, json)?;
        }
        Command::Send {
            agent,
            text,
            file,
            steer,
            queue,
            interrupt,
            wait,
            json,
        } => {
            let agent = ctx.resolve(&agent)?;
            let text = prompt(text, file)?;
            // An agent's message reaches the receiver in its running turn,
            // where it can act on it; the user's waits its turn.
            let mode = match steer || (me().is_some() && !queue && !interrupt) {
                true => SendMode::Steer,
                false => SendMode::Queue,
            };
            if interrupt {
                interrupt_and_settle(&mut ctx, &agent)?;
            }
            return send(&mut ctx, &agent, &text, mode, &wait, json);
        }
        Command::Wait {
            agents,
            all,
            timeout,
            json,
        } => {
            let agents = agents
                .iter()
                .map(|a| ctx.resolve(a))
                .collect::<Result<Vec<_>>>()?;
            return wait::many(&mut ctx, &agents, all, deadline(timeout)?, json);
        }
        Command::New {
            prompt: text,
            file,
            branch,
            pr,
            worktree,
            project,
            base,
            preset,
            harness,
            model,
            effort,
            detach,
            wait,
            json,
        } => {
            let text = prompt(text, file)?;
            let preset = preset
                .map(|name| anyhow::Ok((name.clone(), crate::config::agent_preset(paths, &name)?)))
                .transpose()?;
            let flags = start::Flags {
                harness,
                model,
                effort,
            };
            let caller = ctx.caller();
            let chosen = start::resolve(flags, preset, caller, || {
                crate::config::default_harness(paths)
            })?;
            let start = Start {
                base,
                pr,
                chosen,
                detach,
            };
            return new(
                &mut ctx, &text, branch, worktree, project, start, &wait, json,
            );
        }
        Command::Heartbeat { command } => heartbeat::run(&mut ctx, command)?,
        Command::Approve {
            agent,
            always,
            request,
        } => {
            let agent = ctx.resolve(&agent)?;
            let (id, req) = open_request(&mut ctx, &agent, request)?;
            if matches!(req, chasm_model::Request::Question { .. }) {
                bail!("{} asks a question: `chasm agent answer` it", agent.address);
            }
            let session = agent.id();
            ctx.act(match always {
                true => Action::ApproveAlways {
                    session,
                    request: id.clone(),
                },
                false => Action::Approve {
                    session,
                    request: id.clone(),
                    mode: None,
                },
            })?;
            closed(&mut ctx, &agent, &id)?;
            println!("approved");
        }
        Command::Deny {
            agent,
            reason,
            request,
        } => {
            let agent = ctx.resolve(&agent)?;
            let (id, _) = open_request(&mut ctx, &agent, request)?;
            ctx.act(Action::Deny {
                session: agent.id(),
                request: id.clone(),
                message: reason,
            })?;
            closed(&mut ctx, &agent, &id)?;
            println!("denied");
        }
        Command::Answer {
            agent,
            choices,
            request,
        } => {
            let agent = ctx.resolve(&agent)?;
            let (id, req) = open_request(&mut ctx, &agent, request)?;
            let chasm_model::Request::Question { questions } = req else {
                bail!(
                    "{} isn't asking a question: approve or deny it",
                    agent.address
                );
            };
            let answers = answers(&questions, &choices)?;
            ctx.act(Action::Answer {
                session: agent.id(),
                request: id.clone(),
                answers,
            })?;
            closed(&mut ctx, &agent, &id)?;
            println!("answered");
        }
        Command::Interrupt { agent } => {
            let agent = ctx.resolve(&agent)?;
            match interrupt_turn(&mut ctx, &agent)? {
                true => println!("interrupted"),
                false => println!("not working"),
            }
        }
        Command::Archive { agent, force } => {
            let agent = ctx.resolve(&agent)?;
            archive(&mut ctx, &agent, force)?;
            println!("archived {}", agent.address);
        }
        Command::Handoff {
            agent,
            to,
            text,
            force,
            archive: and_archive,
            wait,
            json,
        } => {
            let agent = ctx.resolve(&agent)?;
            let session = handoff(&mut ctx, &agent, to, force)?;
            ctx.refresh()?;
            let new = ctx.agent(session)?;
            if json {
                if text.is_none() {
                    println!(
                        "{}",
                        serde_json::json!({
                            "agent": new.address,
                            "session": session,
                            "from": agent.address,
                        })
                    );
                }
            } else {
                println!("handed {} over to {}", agent.address, new.address);
            }
            if and_archive {
                archive(&mut ctx, &agent, false).with_context(|| {
                    format!(
                        "handed over to {}, but archiving {}",
                        new.address, agent.address
                    )
                })?;
            }
            if let Some(text) = text {
                return send(&mut ctx, &new, &text, SendMode::Queue, &wait, json);
            }
        }
        Command::Restore { agent } => {
            let agent = ctx.resolve(&agent)?;
            restore(&mut ctx, &agent)?;
            ctx.refresh()?;
            println!("restored as {}", ctx.agent(agent.id())?.address);
        }
        Command::Remove { agent, opts } => {
            let worktree = ctx.agents.removal_worktree(&agent)?.clone();
            if !remove::run(&mut ctx, worktree, opts)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Resume { reference } => resume(&mut ctx, &reference)?,
    }
    Ok(ExitCode::SUCCESS)
}

/// Removes `worktree` as `chasm agent remove` does, from `chasm worktree
/// remove`; `false` if it stopped.
pub fn remove_worktree(
    paths: &ChannelPaths,
    worktree: chasm_protocol::WorktreeRef,
    opts: RemoveOpts,
) -> Result<bool> {
    let mut ctx = Ctx::connect(paths)?;
    remove::run(&mut ctx, worktree, opts)
}

/// When `timeout` from now ends; `None` for zero, which waits without end.
/// Fails for one too long to represent.
pub fn deadline(timeout: Duration) -> Result<Option<Instant>> {
    if timeout.is_zero() {
        return Ok(None);
    }
    match Instant::now().checked_add(timeout) {
        Some(at) => Ok(Some(at)),
        None => bail!("a timeout of {}s is too long", timeout.as_secs()),
    }
}

/// The prompt: `text`, else `file`'s content, else stdin.
fn prompt(text: Option<String>, file: Option<PathBuf>) -> Result<String> {
    let text = match (text, file) {
        (Some(text), _) => text,
        (None, Some(file)) => std::fs::read_to_string(&file)
            .with_context(|| format!("cannot read {}", file.display()))?,
        (None, None) => {
            use std::io::IsTerminal as _;
            if std::io::stdin().is_terminal() {
                bail!("give the prompt as an argument, with --file, or on stdin");
            }
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text
        }
    };
    if text.trim().is_empty() {
        bail!("the prompt is empty");
    }
    Ok(text)
}

/// Sends `text` to `agent`, then with `--wait` waits for the turn it
/// starts and prints the digest.
fn send(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    text: &str,
    mode: SendMode,
    wait: &Wait,
    json: bool,
) -> Result<ExitCode> {
    send_as(ctx, agent, text, mode, wait, json, None, false)
}

/// [`send`], whose `--json` output also has `started`, the start `new`
/// chose, as `start`. A `detached` prompt, the first of a session started
/// with `--detach`, names its sender only in its text, so its turn is
/// reported to nobody.
#[allow(clippy::too_many_arguments)]
fn send_as(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    text: &str,
    mode: SendMode,
    wait: &Wait,
    json: bool,
    started: Option<serde_json::Value>,
    detached: bool,
) -> Result<ExitCode> {
    let json = match json {
        true => Some(started.unwrap_or(serde_json::Value::Null)),
        false => None,
    };
    if me() == Some(agent.id()) {
        bail!("{} is you", agent.address);
    }
    let (text, from) = sender_text(ctx, text, detached);
    let live = ctx.live(agent.id())?;
    let running = matches!(live.state.turn, TurnState::Running { .. });
    let ahead = live.queued.len();
    let id = chasm_client::new_action_id();
    // Followed before sending, so the turn the prompt starts can't be
    // missed.
    let watch = wait
        .wait
        .then(|| wait::Watch::follow_send(&mut ctx.chasmd, agent.id(), id));
    // A prompt that waits behind a running turn can't start its own for a
    // while; otherwise it is confirmed started.
    let start = (!wait.wait && !running).then(|| {
        let watch = wait::Watch::follow_start(&mut ctx.chasmd, agent.id(), id);
        match digest::State::of(agent) {
            digest::State::Failed => watch.after_failure(&live),
            _ => watch,
        }
    });
    let action = Action::Send {
        session: agent.id(),
        text,
        attachments: Vec::new(),
        mode,
        consumes_draft_rev: None,
        from,
    };
    match ctx.chasmd.act_with_id(id, action)? {
        ActResult::Done { .. } => {}
        ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
    }
    if let Some(watch) = start {
        confirm_start(ctx, agent, watch)?;
    }
    let (result, line) = sent(&agent.address, mode, running, ahead);
    report_sent(ctx, agent, id, (result, &line), watch, wait, json)
}

/// `text` with the header that names the agent sending it, if one does,
/// and the session it is sent `from`: `None` for a `detached` prompt.
fn sender_text(ctx: &Ctx<'_>, text: &str, detached: bool) -> (String, Option<SessionId>) {
    match (me(), detached) {
        (Some(me), false) => {
            let header = chasm_model::agent_message_header(&ctx.agents.name(me));
            (header + text, Some(me))
        }
        (Some(me), true) => {
            let header = chasm_model::detached_message_header(&ctx.agents.name(me));
            (header + text, None)
        }
        (None, _) => (text.to_owned(), None),
    }
}

/// What `send` tells of a prompt sent to the agent at `address` in `mode`,
/// with its turn `running` and `ahead` prompts queued before it: its
/// `--json` result, and the line it prints.
fn sent(address: &str, mode: SendMode, running: bool, ahead: usize) -> (&'static str, String) {
    match (mode, running, ahead) {
        (SendMode::Steer, true, _) => (
            "steered",
            format!("steered into {address}'s running turn: it sees it once its current step ends"),
        ),
        (_, false, 0) => ("sent", format!("sent: {address} started a turn for it")),
        (_, _, ahead) => (
            "queued",
            format!("queued until {address}'s turn ends ({ahead} ahead): it hasn't seen it yet"),
        ),
    }
}

/// How long a prompt may take to start its turn before `send` and `new`
/// give up on it.
const START_WAIT: Duration = Duration::from_secs(60);

/// Returns once the prompt sent to `agent` has started its turn; an
/// error says why it can't.
fn confirm_start(ctx: &mut Ctx<'_>, agent: &Agent, watch: wait::Watch) -> Result<()> {
    let reason = match wait::started(ctx, &watch, deadline(START_WAIT)?)? {
        Some(Ok(())) => return Ok(()),
        Some(Err(reason)) => reason,
        None => {
            ctx.refresh()?;
            let state = digest::State::of(&ctx.agent(agent.id())?);
            format!("it is still {}", state.as_str())
        }
    };
    bail!("{} did not start its turn: {reason}", agent.address)
}

/// Reports the prompt `id` sent to `agent` as `sent`, its `--json`
/// result and the line printed otherwise, after waiting for its turn with
/// `watch`, if the command waits.
/// `json` is `Some` for `--json`, holding the start `new` chose, or
/// `null` for none, which it prints as `start`.
fn report_sent(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    id: ActionId,
    (result, sent): (&str, &str),
    watch: Option<wait::Watch>,
    wait: &Wait,
    json: Option<serde_json::Value>,
) -> Result<ExitCode> {
    let Some(watch) = watch else {
        match json {
            Some(start) => {
                let mut out = serde_json::json!({
                    "agent": agent.address,
                    "session": agent.id(),
                    "result": result,
                    "action_id": id,
                });
                if !start.is_null() {
                    out["start"] = start;
                }
                println!("{out}");
            }
            None => println!("{sent}"),
        }
        return Ok(ExitCode::SUCCESS);
    };
    if json.is_none() {
        println!("{sent}");
    }
    let mut inbox = me().map(|me| wait::Inbox::follow(&mut ctx.chasmd, me));
    let (outcomes, arrived) = wait::until(
        ctx,
        &[watch],
        false,
        inbox.as_mut(),
        deadline(wait.timeout)?,
    )?;
    ctx.refresh()?;
    if let Some(arrived) = arrived {
        let line = wait::arrived_line(&ctx.agents, arrived);
        match json {
            Some(_) => println!(
                "{}",
                serde_json::json!({"outcome": "message", "line": line})
            ),
            None => println!("{line}"),
        }
        return Ok(ExitCode::from(wait::MESSAGE_EXIT));
    }
    let outcome = outcomes[0];
    let agent = ctx.agent(agent.id())?;
    let Some(start) = json else {
        if outcome == Outcome::Timeout {
            println!(
                "timed out waiting; still {}",
                digest::State::of(&agent).as_str()
            );
        }
        ctx.print_digest(&agent, digest::Shown::LATEST, false)?;
        return Ok(outcome.exit_code());
    };
    let mut digest = ctx.digest_json(&agent, 1)?;
    if !start.is_null() {
        digest["start"] = start;
    }
    println!("{digest}");
    Ok(outcome.exit_code())
}

/// Interrupts the agent's running turn, if one runs; whether one did.
fn interrupt_turn(ctx: &mut Ctx<'_>, agent: &Agent) -> Result<bool> {
    let live = ctx.live(agent.id())?;
    let TurnState::Running { turn, .. } = live.state.turn else {
        return Ok(false);
    };
    match ctx.chasmd.act(Action::Interrupt {
        session: agent.id(),
        turn,
    })? {
        ActResult::Done { .. } => Ok(true),
        ActResult::Rejected {
            reason: Rejection::NotCurrentTurn {},
        } => Ok(false),
        ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
    }
}

/// How long an interrupted turn may take to end.
const SETTLE_WAIT: Duration = Duration::from_secs(30);

/// Interrupts the running turn, if any, and waits until it has ended.
fn interrupt_and_settle(ctx: &mut Ctx<'_>, agent: &Agent) -> Result<()> {
    if !interrupt_turn(ctx, agent)? {
        return Ok(());
    }
    let deadline = Instant::now() + SETTLE_WAIT;
    while matches!(ctx.live(agent.id())?.state.turn, TurnState::Running { .. }) {
        if Instant::now() >= deadline {
            bail!("the interrupted turn of {} hasn't ended", agent.address);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The open request `n` (from 1), or the only one.
fn open_request(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    n: Option<usize>,
) -> Result<(RequestId, chasm_model::Request)> {
    let live = ctx.live(agent.id())?;
    let requests = &live.state.open_requests;
    let found = match (n, requests.len()) {
        (_, 0) => bail!("{} isn't waiting on anything", agent.address),
        (None, 1) => &requests[0],
        (None, k) => bail!(
            "{} has {k} open requests; pick one with --request (see `chasm agent read {}`)",
            agent.address,
            agent.address
        ),
        (Some(n), k) if n == 0 || n > k => bail!("no request {n}; {} has {k}", agent.address),
        (Some(n), _) => &requests[n - 1],
    };
    Ok((found.id.clone(), found.req.clone()))
}

/// How long an answered request may take to close.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// Waits until the agent no longer holds request `id`, so a `wait` right
/// after an answer doesn't stop on it; gives up quietly after
/// [`CLOSE_WAIT`].
fn closed(ctx: &mut Ctx<'_>, agent: &Agent, id: &RequestId) -> Result<()> {
    let deadline = Instant::now() + CLOSE_WAIT;
    while Instant::now() < deadline {
        let live = ctx.live(agent.id())?;
        if !live.state.open_requests.iter().any(|r| r.id == *id) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Each question's answer from its choice: option numbers or labels,
/// comma-separated for a multi-select, else free text.
fn answers(questions: &[chasm_model::Question], choices: &[String]) -> Result<Vec<QuestionAnswer>> {
    if choices.len() != questions.len() {
        bail!(
            "{} questions asked, {} answers given: one per question, in order",
            questions.len(),
            choices.len()
        );
    }
    let mut out = Vec::new();
    for (question, choice) in questions.iter().zip(choices) {
        let pick = |part: &str| -> Option<String> {
            let part = part.trim();
            if let Ok(n) = part.parse::<usize>() {
                return question
                    .options
                    .get(n.checked_sub(1)?)
                    .map(|o| o.label.clone());
            }
            question
                .options
                .iter()
                .find(|o| o.label.eq_ignore_ascii_case(part))
                .map(|o| o.label.clone())
        };
        let parts: Vec<&str> = match question.multi_select {
            true => choice.split(',').collect(),
            false => vec![choice.as_str()],
        };
        let labels: Option<Vec<String>> = parts.iter().map(|p| pick(p)).collect();
        out.push(match labels {
            Some(labels) => QuestionAnswer {
                question: question.question.clone(),
                labels,
                text: None,
            },
            None => QuestionAnswer {
                question: question.question.clone(),
                labels: Vec::new(),
                text: Some(choice.clone()),
            },
        });
    }
    Ok(out)
}

fn archive(ctx: &mut Ctx<'_>, agent: &Agent, force: bool) -> Result<()> {
    if force {
        interrupt_and_settle(ctx, agent)?;
    }
    let deadline = Instant::now() + SETTLE_WAIT;
    loop {
        match ctx.chasmd.act(Action::Archive {
            session: agent.id(),
            force: false,
        })? {
            ActResult::Done { .. } => return Ok(()),
            // An interrupted turn's end may not have reached chasmd's
            // check yet.
            ActResult::Rejected {
                reason:
                    Rejection::Busy {
                        reason: BusyReason::Turn {},
                    },
            } if force && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(200));
            }
            ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
        }
    }
}

/// Hands `agent` over to an agent of `to`; the new session. With `force`,
/// a running turn refusing it is interrupted first, and only then.
fn handoff(ctx: &mut Ctx<'_>, agent: &Agent, to: Harness, force: bool) -> Result<SessionId> {
    let mut deadline = None;
    loop {
        match ctx.chasmd.act(Action::HandOver {
            session: agent.id(),
            to,
        })? {
            ActResult::Done {
                created: Some(Created::Session { session }),
                ..
            } => return Ok(session),
            ActResult::Done { created, .. } => bail!(crate::unexpected("result", created)),
            ActResult::Rejected {
                reason:
                    Rejection::Busy {
                        reason: BusyReason::Turn {},
                    },
            } if force => match deadline {
                None => {
                    interrupt_and_settle(ctx, agent)?;
                    deadline = Some(Instant::now() + SETTLE_WAIT);
                }
                // An interrupted turn's end may not have reached chasmd's
                // check yet.
                Some(at) if Instant::now() < at => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                Some(_) => bail!("the interrupted turn of {} hasn't ended", agent.address),
            },
            ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
        }
    }
}

fn restore(ctx: &mut Ctx<'_>, agent: &Agent) -> Result<()> {
    let deadline = Instant::now() + SETTLE_WAIT;
    loop {
        match ctx.chasmd.act(Action::Restore {
            session: agent.id(),
        })? {
            ActResult::Done { .. } => return Ok(()),
            ActResult::Rejected {
                reason: Rejection::StopPending {},
            } if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(200)),
            ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
        }
    }
}

/// How a new agent starts, beside its prompt and where.
struct Start {
    base: Option<String>,
    /// A pull request to create the worktree for, instead of a branch.
    pr: Option<String>,
    chosen: start::Chosen,
    /// Started as a session of its own (`--detach`): no parent, and its
    /// first prompt's turn is reported to nobody.
    detach: bool,
}

impl Start {
    fn harness(&self) -> Harness {
        self.chosen.harness.value
    }

    fn model(&self) -> Option<String> {
        self.chosen.model.as_ref().map(|c| c.value.clone())
    }

    fn effort(&self) -> Option<String> {
        self.chosen.effort.as_ref().map(|c| c.value.clone())
    }
}

#[allow(clippy::too_many_arguments)]
fn new(
    ctx: &mut Ctx<'_>,
    text: &str,
    branch: Option<String>,
    worktree: Option<String>,
    project: Option<String>,
    start: Start,
    wait: &Wait,
    json: bool,
) -> Result<ExitCode> {
    let harness = start.harness();
    if let Some(model) = &start.model() {
        harness.check_model(model).map_err(anyhow::Error::msg)?;
    }
    if let Some(effort) = &start.effort() {
        harness.check_effort(effort).map_err(anyhow::Error::msg)?;
    }
    let target: WorktreeRef = match (branch, worktree) {
        (name, _) if name.is_some() || start.pr.is_some() => {
            let name = name.unwrap_or_default();
            let project = match project {
                Some(name) => ctx
                    .agents
                    .projects
                    .iter()
                    .find(|(_, n)| **n == name)
                    .map(|(id, _)| id.clone())
                    .ok_or_else(|| anyhow!("no project {name:?}"))?,
                None => ctx.here()?.project,
            };
            if let Some(root) = ctx.agents.roots.get(&project).cloned() {
                check_listed(ctx, &start, &root)?;
            }
            return new_worktree(ctx, project, name, text, start, wait, json);
        }
        (_, Some(worktree)) => ctx
            .agents
            .worktree(&worktree)
            .map_err(anyhow::Error::msg)?
            .clone(),
        (_, None) => ctx.here()?,
    };
    check_listed(ctx, &start, &target.path)?;
    let (model, effort) = (start.model(), start.effort());
    let created = match ctx.chasmd.act(Action::NewSession {
        cwd: target.path.clone(),
        parent: me().filter(|_| !start.detach),
        harness,
        resume: None,
        fork: false,
        ask_approvals: false,
    })? {
        ActResult::Done { created, .. } => created,
        ActResult::Rejected { reason } => bail!("{}", start_rejection(&start.chosen, &reason)),
    };
    let Some(Created::Session { session }) = created else {
        bail!(crate::unexpected("result", created));
    };
    // Chosen before its first prompt goes, which they come ahead of.
    if let Some(model) = model {
        ctx.act(Action::SetModel { session, model })?;
    }
    if let Some(effort) = effort {
        ctx.act(Action::SetEffort { session, effort })?;
    }
    ctx.refresh()?;
    let agent = ctx.agent(session)?;
    // With --json the digest, or the sent result, is the only output.
    let shown = start.chosen.with_defaults(agent.summary.defaults.as_ref());
    if !json {
        println!("started {}", agent.address);
        println!("as {}", shown.describe());
    }
    let started = json.then(|| shown.json());
    let code = send_as(
        ctx,
        &agent,
        text,
        SendMode::Queue,
        wait,
        json,
        started,
        start.detach,
    )?;
    Ok(code)
}

/// Checks the chosen model and effort against the models the harness's
/// agent lists in `cwd`, which chasmd reads for the composer's picker,
/// before anything starts. Where they can't be known, the choice goes to
/// the agent unchecked, with a note saying so.
fn check_listed(ctx: &mut Ctx<'_>, start: &Start, cwd: &str) -> Result<()> {
    let harness = start.harness();
    let (model, effort) = (start.model(), start.effort());
    if !harness.caps().reported_models || (model.is_none() && effort.is_none()) {
        return Ok(());
    }
    let asked = FetchReq::StartModels {
        harness,
        cwd: cwd.to_owned(),
    };
    let unchecked = |why: &str| {
        let chosen = [model.as_deref(), effort.as_deref()]
            .into_iter()
            .flatten()
            .map(|c| format!("{c:?}"))
            .collect::<Vec<_>>()
            .join(" and ");
        eprintln!("note: {why}, so {chosen} goes to {harness} unchecked");
    };
    match ctx.chasmd.fetch(asked)? {
        Ok(FetchBody::StartModels { models, .. }) if models.is_empty() => {
            unchecked(&format!("{harness} listed no models here"));
        }
        Ok(FetchBody::StartModels { models, default }) => harness
            .check_listed(
                &models,
                model.as_deref(),
                effort.as_deref(),
                default.as_deref(),
            )
            .map_err(anyhow::Error::msg)?,
        Ok(other) => bail!(crate::unexpected("StartModels", other)),
        Err(e) => unchecked(&format!(
            "chasm can't list {harness}'s models: {}",
            remove::fetch_error(&e)
        )),
    }
    Ok(())
}

/// Why chasmd refused to start the agent, saying where its harness came
/// from when it can't run it.
fn start_rejection(chosen: &start::Chosen, reason: &Rejection) -> String {
    match reason {
        Rejection::HarnessUnavailable { .. } => chosen.unavailable(rejection(reason)),
        _ => rejection(reason),
    }
}

/// Creates worktree `name` with an agent whose first prompt is `text`:
/// chasmd holds the prompt until the worktree's setup ends, so a failed
/// hook's retry or continue still delivers it.
fn new_worktree(
    ctx: &mut Ctx<'_>,
    project: ProjectId,
    name: String,
    text: &str,
    start: Start,
    wait: &Wait,
    json: bool,
) -> Result<ExitCode> {
    let (harness, model, effort) = (start.harness(), start.model(), start.effort());
    let Start {
        base,
        pr,
        chosen,
        detach,
    } = start;
    let (text, from) = sender_text(ctx, text, detach);
    let id = chasm_client::new_action_id();
    let action = Action::CreateWorktree {
        project,
        name,
        pr,
        base,
        prompt: Some(text),
        attachments: Vec::new(),
        agent: true,
        harness,
        from,
        model,
        effort,
    };
    let session = match ctx.chasmd.act_with_id(id, action)? {
        ActResult::Done {
            created:
                Some(Created::Worktree {
                    session: Some(session),
                    ..
                }),
            ..
        } => session,
        ActResult::Done { created, .. } => bail!(crate::unexpected("result", created)),
        ActResult::Rejected { reason } => {
            let mut message = start_rejection(&chosen, &reason);
            // The operation kept, unless another client retried it since.
            let kept = ctx.chasmd.index().ok().and_then(|rows| {
                rows.into_iter().find_map(|row| match row {
                    chasm_protocol::Row::WorktreeOp(op) if op.id == id && op.attempt == id => {
                        Some(op)
                    }
                    _ => None,
                })
            });
            if let Some(op) = kept {
                message += &format!(
                    "\nthe setup and its first prompt wait: \
                     `chasm ctl act retry-worktree-op {id} --attempt {}` runs the step again",
                    op.attempt
                );
                if op.can_continue {
                    message += ", `continue-worktree-op` skips it";
                }
            }
            bail!("{message}")
        }
    };
    ctx.refresh()?;
    let agent = ctx.agent(session)?;
    // With --json the digest, or the sent result, is the only output.
    let shown = chosen.with_defaults(agent.summary.defaults.as_ref());
    if !json {
        println!("started {}", agent.address);
        println!("as {}", shown.describe());
    }
    let started = json.then(|| shown.json());
    // The prompt may have been delivered, and its turn run, before the
    // watch starts: it reads the timeline from the start.
    let watch = wait::Watch::follow_new(&mut ctx.chasmd, session, id);
    if wait.wait {
        return report_sent(
            ctx,
            &agent,
            id,
            ("sent", "sent"),
            Some(watch),
            wait,
            started,
        );
    }
    confirm_start(ctx, &agent, watch)?;
    report_sent(ctx, &agent, id, ("sent", "sent"), None, wait, started)
}

/// Continues an ended agent, or a past session from history.
fn resume(ctx: &mut Ctx<'_>, reference: &str) -> Result<()> {
    if let Some((harness, native_id)) = crate::history::history_ref(reference) {
        return crate::history::resume(ctx, harness, native_id);
    }
    let agent = ctx.resolve(reference)?;
    if agent.archived() {
        restore(ctx, &agent)?;
    }
    let live = ctx.live(agent.id())?;
    if matches!(live.state.run, chasm_model::RunState::Running { .. }) {
        ctx.refresh()?;
        println!("{} is running", ctx.agent(agent.id())?.address);
        return Ok(());
    }
    match crate::request(
        ctx.paths,
        ctl::Request::Resume {
            session_id: agent.id().to_string(),
        },
    )? {
        Response::Resumed { .. } => {}
        Response::ResumeBlocked { check, detail } => {
            bail!("cannot resume {} ({check:?}): {detail}", agent.address)
        }
        other => bail!(crate::unexpected("response", other)),
    }
    ctx.refresh()?;
    println!("resumed {}", ctx.agent(agent.id())?.address);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_duration("10m"), Ok(Duration::from_secs(600)));
        assert_eq!(parse_duration("2h"), Ok(Duration::from_secs(7200)));
        assert_eq!(parse_duration("30"), Ok(Duration::from_secs(30)));
        assert_eq!(parse_duration("0"), Ok(Duration::ZERO));
        assert_eq!(parse_duration("1d"), Ok(Duration::from_secs(86_400)));
        assert!(parse_duration("1w").is_err());
        let huge = format!("{}d", u64::MAX / 86_400 + 1);
        assert_eq!(parse_duration(&huge), Err(format!("{huge:?} is too long")));
        assert!(parse_duration(&u64::MAX.to_string()).is_err());
        let overflow = format!("{}0s", u64::MAX);
        assert_eq!(
            parse_duration(&overflow),
            Err(format!("{overflow:?} is too long"))
        );
        assert!(parse_duration("m").is_err());
    }
}
