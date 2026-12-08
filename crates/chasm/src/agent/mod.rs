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
use chasm_core::channel::ChannelPaths;
use chasm_daemon::ctl::{self, Response};
use chasm_model::{ActionId, Harness, RequestId, SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, BusyReason, Created, FetchBody, FetchError, FetchReq, LiveSnapshot,
    ProjectId, QuestionAnswer, Rejection, SendMode, TimelineRow, Topic, TopicSnapshot, WorktreeRef,
};

pub mod address;
pub mod digest;
pub mod chasmd;
mod heartbeat;
mod wait;

use address::{Agent, Agents};
use chasmd::Chasmd;
use wait::Outcome;

/// Names, in an agent run's environment, the session it belongs to.
pub const SESSION_ENV: &str = chasm_daemon::launch::SESSION_ENV;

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
        /// Settled agents too
        #[arg(long)]
        settled: bool,
        /// One JSON object per agent
        #[arg(long)]
        json: bool,
    },
    /// Print an agent's status, open requests, latest prompt and reply.
    /// Marks nothing seen
    Read {
        agent: String,
        /// How many of the latest turns to show
        #[arg(long, default_value_t = 1)]
        turns: usize,
        /// Show tool calls, one line each
        #[arg(long)]
        tools: bool,
        #[arg(long)]
        json: bool,
    },
    /// Send an agent a prompt, queued after its running turn by default
    Send {
        agent: String,
        /// The prompt; else --file, else stdin
        text: Option<String>,
        /// Read the prompt from this file
        #[arg(long, conflicts_with = "text")]
        file: Option<PathBuf>,
        /// Send it into the running turn instead of queueing it
        #[arg(long, conflicts_with = "interrupt")]
        steer: bool,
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
    /// you, 4 when it failed, 5 on timeout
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
        /// The prompt; else --file
        prompt: Option<String>,
        /// Read the prompt from this file
        #[arg(long, conflicts_with = "prompt")]
        file: Option<PathBuf>,
        /// Create a worktree on this new branch for it, running the
        /// project's .workmux.yaml hooks
        #[arg(long, conflicts_with = "worktree")]
        branch: Option<String>,
        /// Start it in this existing worktree, by handle or path; by
        /// default CHASM_WORKTREE, else the one holding the current
        /// directory
        #[arg(long)]
        worktree: Option<String>,
        /// The project --branch creates the worktree in, by name
        #[arg(long, requires = "branch")]
        project: Option<String>,
        /// The agent: claude, agy, pi or codex
        #[arg(long, default_value = "claude")]
        harness: Harness,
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
    /// Archive an agent, as the app's settle does: it leaves the list and
    /// its run stops; restore brings it back
    Settle {
        agent: String,
        /// Interrupt its running turn first
        #[arg(long)]
        force: bool,
    },
    /// Bring a settled agent back
    Restore { agent: String },
    /// Continue an agent's conversation in another harness: a new agent
    /// in the same worktree whose first prompt carries the conversation so
    /// far. The agent handed over is left as it is. Prints the new agent's
    /// address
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
        /// Settle the agent handed over once the new one exists
        #[arg(long)]
        settle: bool,
        #[command(flatten)]
        wait: Wait,
        #[arg(long)]
        json: bool,
    },
    /// Remove an agent's worktree, as the app's "Remove worktree…" does:
    /// its agents are settled and its terminals closed, and a snapshot
    /// keeps its work for 30 days. Prints what it would lose and stop, and
    /// stops there unless --yes or there is nothing
    Remove {
        /// An agent, or a worktree by handle or path
        agent: String,
        /// Remove it although work exists only there or something runs
        /// there
        #[arg(long)]
        yes: bool,
        /// Delete the worktree's branch too
        #[arg(long)]
        delete_branch: bool,
        /// Remove it although processes chasm didn't start work there,
        /// leaving them running
        #[arg(long)]
        allow_processes: bool,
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

/// Parses `90s`, `10m`, `1h` or plain seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let (n, unit) = match s.find(|c: char| !c.is_ascii_digit()) {
        Some(i) => s.split_at(i),
        None => (s, "s"),
    };
    let n: u64 = n.parse().map_err(|_| format!("{s:?} is not a duration"))?;
    let secs = match unit {
        "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        _ => return Err(format!("{s:?} is not a duration: use s, m, h or d")),
    };
    Ok(Duration::from_secs(secs))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The calling agent's own session, if chasm runs it.
fn me() -> Option<SessionId> {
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
            other => bail!("unexpected Live snapshot {other:?}"),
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
            Ok(other) => bail!("unexpected fetch result {other:?}"),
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
    pub fn print_digest(
        &mut self,
        agent: &Agent,
        turns: usize,
        tools: bool,
        json: bool,
    ) -> Result<()> {
        let live = self.live(agent.id()).ok();
        let tail = (turns.max(1) * 300).min(2000) as u32;
        let rows = self.rows(agent.id(), tail)?;
        if json {
            let digest = digest::json(agent, live.as_ref(), &rows, turns, now_ms());
            println!("{digest}");
        } else {
            print!(
                "{}",
                digest::text(
                    &self.agents,
                    agent,
                    live.as_ref(),
                    &rows,
                    turns,
                    tools,
                    now_ms()
                )
            );
        }
        Ok(())
    }

    /// The worktree the caller works in: CHASM_WORKTREE, else the one
    /// holding the current directory.
    fn here(&self) -> Result<WorktreeRef> {
        let worktree = std::env::var_os(chasm_daemon::launch::WORKTREE_ENV)
            .filter(|w| !w.is_empty())
            .map(PathBuf::from);
        let request = ctl::Request::ResolveTarget {
            worktree,
            caller: std::env::current_dir()?,
            launch: None,
        };
        match crate::request(self.paths, request)? {
            Response::TargetResolved { worktree, .. } => Ok(worktree),
            other => bail!("unexpected response {other:?}"),
        }
    }
}

/// What a rejected action means for the caller.
pub fn rejection(reason: &Rejection) -> String {
    match reason {
        Rejection::NotReady {} => "chasmd is still starting; try again".to_owned(),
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
        Rejection::Settled {} => "the agent is settled; `chasm agent restore` it first".to_owned(),
        Rejection::Busy { reason } => match reason {
            BusyReason::Turn {} => "the agent is working; --force interrupts it".to_owned(),
            BusyReason::Request {} => "the agent waits on a request".to_owned(),
            BusyReason::Prompt {} => "the agent has prompts queued or on their way".to_owned(),
            BusyReason::Task {} => "a background task the agent started is running".to_owned(),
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
            settled,
            json,
        } => list(&mut ctx, project, here, settled, json)?,
        Command::Read {
            agent,
            turns,
            tools,
            json,
        } => {
            let agent = ctx.resolve(&agent)?;
            ctx.print_digest(&agent, turns, tools, json)?;
        }
        Command::Send {
            agent,
            text,
            file,
            steer,
            interrupt,
            wait,
            json,
        } => {
            let agent = ctx.resolve(&agent)?;
            let text = prompt(text, file, true)?;
            let mode = match steer {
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
            return wait::many(&mut ctx, &agents, all, deadline(timeout), json);
        }
        Command::New {
            prompt: text,
            file,
            branch,
            worktree,
            project,
            harness,
            wait,
            json,
        } => {
            let text = prompt(text, file, false)?;
            return new(
                &mut ctx, &text, branch, worktree, project, harness, &wait, json,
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
        Command::Settle { agent, force } => {
            let agent = ctx.resolve(&agent)?;
            settle(&mut ctx, &agent, force)?;
            println!("settled {}", agent.address);
        }
        Command::Handoff {
            agent,
            to,
            text,
            force,
            settle: and_settle,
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
            if and_settle {
                settle(&mut ctx, &agent, false).with_context(|| {
                    format!(
                        "handed over to {}, but settling {}",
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
        Command::Remove {
            agent,
            yes,
            delete_branch,
            allow_processes,
        } => {
            let worktree = match ctx.agents.resolve(&agent) {
                Ok(found) => found
                    .worktree
                    .clone()
                    .ok_or_else(|| anyhow!("{} isn't in a registered worktree", found.address))?,
                Err(unresolved) => match ctx.agents.worktree(&agent) {
                    Ok(worktree) => worktree.clone(),
                    Err(_) => return Err(unresolved.into()),
                },
            };
            if !remove(&mut ctx, worktree, yes, delete_branch, allow_processes)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Resume { reference } => resume(&mut ctx, &reference)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn deadline(timeout: Duration) -> Option<Instant> {
    (!timeout.is_zero()).then(|| Instant::now() + timeout)
}

/// The prompt: `text`, else `file`'s content, else stdin if `stdin`.
fn prompt(text: Option<String>, file: Option<PathBuf>, stdin: bool) -> Result<String> {
    let text = match (text, file) {
        (Some(text), _) => text,
        (None, Some(file)) => std::fs::read_to_string(&file)
            .with_context(|| format!("cannot read {}", file.display()))?,
        (None, None) if stdin => {
            use std::io::IsTerminal as _;
            if std::io::stdin().is_terminal() {
                bail!("give the prompt as an argument, with --file, or on stdin");
            }
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text
        }
        (None, None) => bail!("give the prompt as an argument or with --file"),
    };
    if text.trim().is_empty() {
        bail!("the prompt is empty");
    }
    Ok(text)
}

fn list(
    ctx: &mut Ctx<'_>,
    project: Option<String>,
    here: bool,
    settled: bool,
    json: bool,
) -> Result<()> {
    let here = match here {
        true => Some(ctx.here()?),
        false => None,
    };
    if let Some(name) = &project
        && !ctx.agents.projects.values().any(|p| p == name)
    {
        bail!("no project {name:?}");
    }
    let me = me();
    let now = now_ms();
    let mut shown: Vec<Agent> = ctx
        .agents
        .agents
        .iter()
        .filter(|a| settled || !a.settled())
        .filter(|a| project.is_none() || a.project == project)
        .filter(|a| here.is_none() || a.worktree == here)
        .cloned()
        .collect();
    let rank = |a: &Agent| match digest::State::of(a) {
        digest::State::NeedsYou => 0,
        digest::State::Failed => 1,
        digest::State::Working => 2,
        digest::State::Idle => 3,
        digest::State::Settled => 4,
    };
    shown.sort_by(|a, b| {
        (a.project.is_none(), &a.project, rank(a), &a.address).cmp(&(
            b.project.is_none(),
            &b.project,
            rank(b),
            &b.address,
        ))
    });
    // When each working agent's turn started.
    let mut since = std::collections::HashMap::new();
    for agent in shown
        .iter()
        .filter(|a| digest::State::of(a) == digest::State::Working)
    {
        if let Ok(live) = ctx.live(agent.id())
            && let Some(at) = digest::working_since(&live.state)
        {
            since.insert(agent.id(), at);
        }
    }
    if json {
        for agent in &shown {
            let mut line = digest::summary_json(agent, now, since.get(&agent.id()).copied());
            line["you"] = (me == Some(agent.id())).into();
            println!("{line}");
        }
        return Ok(());
    }
    if shown.is_empty() {
        println!("no agents");
        return Ok(());
    }
    let statuses: Vec<String> = shown
        .iter()
        .map(|a| digest::status(a, now, since.get(&a.id()).copied()))
        .collect();
    let lines: Vec<Line> = shown
        .iter()
        .zip(statuses)
        .map(|(agent, status)| Line {
            title: agent.summary.title.clone(),
            status,
            age: digest::age(now - agent.summary.last_activity_ms),
            address: agent.address.clone(),
            you: me == Some(agent.id()),
        })
        .collect();
    let mut group = None;
    for (agent, line) in shown.iter().zip(table(&lines)) {
        if group != Some(&agent.project) {
            group = Some(&agent.project);
            println!("{}", agent.project.as_deref().unwrap_or("(no project)"));
        }
        println!("{line}");
    }
    Ok(())
}

/// An agent's line in `list`'s table.
struct Line {
    title: Option<String>,
    status: String,
    age: String,
    address: String,
    you: bool,
}

/// The longest title `list` shows, in characters.
const TITLE_MAX: usize = 60;

/// `list`'s table: each agent's title first, a session without one as a
/// new session, then its status, last activity and the address to name
/// it by in other commands; columns aligned.
fn table(lines: &[Line]) -> Vec<String> {
    let titles: Vec<String> = lines
        .iter()
        .map(
            |l| match l.title.as_deref().filter(|t| !t.trim().is_empty()) {
                Some(t) => printable(&digest::one_line(t, TITLE_MAX)),
                None => chasm_model::UNTITLED.to_owned(),
            },
        )
        .collect();
    let cells = |s: &str| unicode_width::UnicodeWidthStr::width(s);
    let pad = |s: &str, w: usize| format!("{s}{}", " ".repeat(w.saturating_sub(cells(s))));
    let title_w = titles.iter().map(|t| cells(t)).max().unwrap_or(0);
    let status_w = lines.iter().map(|l| cells(&l.status)).max().unwrap_or(0);
    lines
        .iter()
        .zip(&titles)
        .map(|(l, title)| {
            let you = if l.you { "  (you)" } else { "" };
            format!(
                "  {}  {}  {:>4} ago  {}{you}",
                pad(title, title_w),
                pad(&l.status, status_w),
                l.age,
                l.address
            )
        })
        .collect()
}

/// `s` with its control characters escaped.
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| match c.is_control() {
            true => c.escape_default().to_string(),
            false => c.to_string(),
        })
        .collect()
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
    let from = me();
    if from == Some(agent.id()) {
        bail!("{} is you", agent.address);
    }
    let text = match from {
        Some(from) => chasm_model::agent_message_header(&ctx.agents.name(from)) + text,
        None => text.to_owned(),
    };
    let live = ctx.live(agent.id())?;
    let running = matches!(live.state.turn, TurnState::Running { .. });
    let ahead = live.queued.len();
    // Followed before sending, so the turn the prompt starts can't be
    // missed.
    let watch = wait
        .wait
        .then(|| wait::Watch::follow(&mut ctx.chasmd, agent.id()));
    let id = chasm_client::new_action_id();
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
    let sent = match (mode, running || ahead > 0) {
        (SendMode::Steer, true) => "steered".to_owned(),
        (_, false) => "sent".to_owned(),
        (SendMode::Queue, true) => format!("queued ({ahead} ahead)"),
    };
    report_sent(ctx, agent, id, &sent, watch, wait, json)
}

/// Reports the prompt `id` sent to `agent`, after waiting for its turn
/// with `watch`, if the command waits.
fn report_sent(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    id: ActionId,
    sent: &str,
    watch: Option<wait::Watch>,
    wait: &Wait,
    json: bool,
) -> Result<ExitCode> {
    let Some(mut watch) = watch else {
        match json {
            true => println!(
                "{}",
                serde_json::json!({
                    "agent": agent.address,
                    "session": agent.id(),
                    "result": sent,
                    "action_id": id,
                })
            ),
            false => println!("{sent}"),
        }
        return Ok(ExitCode::SUCCESS);
    };
    if !json {
        println!("{sent}");
    }
    watch.fence(id);
    let outcome = wait::until(ctx, &mut [watch], false, deadline(wait.timeout))?[0];
    ctx.refresh()?;
    let agent = ctx.agent(agent.id())?;
    if !json && outcome == Outcome::Timeout {
        println!(
            "timed out waiting; still {}",
            digest::State::of(&agent).as_str()
        );
    }
    ctx.print_digest(&agent, 1, false, json)?;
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

fn settle(ctx: &mut Ctx<'_>, agent: &Agent, force: bool) -> Result<()> {
    if force {
        interrupt_and_settle(ctx, agent)?;
    }
    let deadline = Instant::now() + SETTLE_WAIT;
    loop {
        match ctx.chasmd.act(Action::Settle {
            session: agent.id(),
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
            ActResult::Done { created, .. } => bail!("unexpected result {created:?}"),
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

/// Paths of each kind `remove` lists before summing up the rest.
const PATHS_SHOWN: usize = 6;

/// Removes `worktree` as the app's remove sheet does: by chasmd's
/// inspection and its token, with chasmd settling the agents and closing
/// the terminals there first. Stops, printing what it found, where the
/// sheet would wait for the user: when work exists only there or
/// something runs there, unless `yes`; when processes chasm didn't start
/// run there, unless `allow_processes`; and when the worktree changed
/// since the inspection. `false` if it stopped.
fn remove(
    ctx: &mut Ctx<'_>,
    worktree: WorktreeRef,
    yes: bool,
    delete_branch: bool,
    allow_processes: bool,
) -> Result<bool> {
    let name = address::handle(&worktree.path)
        .unwrap_or(&worktree.path)
        .to_owned();
    let inspection = match ctx.chasmd.fetch(FetchReq::InspectWorktree {
        worktree: worktree.clone(),
    })? {
        Ok(FetchBody::InspectWorktree { inspection }) => inspection,
        Ok(other) => bail!("unexpected fetch result {other:?}"),
        Err(e) => bail!("{} can't be inspected: {}", worktree.path, fetch_error(&e)),
    };
    if inspection.main {
        bail!("{name} is the project's main worktree, which isn't removed");
    }
    if let Some(why) = &inspection.locked {
        bail!("git has {name} locked, so it isn't removed: {why}");
    }
    let Some(token) = inspection.token.clone() else {
        bail!(
            "{name} has merge conflicts ({}), which a snapshot can't keep; resolve them first",
            inspection.conflicted.join(", ")
        );
    };
    let branch = match (&inspection.branch, delete_branch) {
        (Some(branch), false) => format!("branch {branch} is kept"),
        (Some(branch), true) => format!("branch {branch} is deleted too"),
        (None, _) => "HEAD is detached".to_owned(),
    };
    println!("worktree {name} ({}); {branch}", worktree.path);
    let found = review(&ctx.agents, &inspection, delete_branch);
    print!("{}", found.text);
    if found.outside && !allow_processes {
        println!(
            "not removed: --allow-processes removes it with the processes chasm didn't start left running"
        );
        return Ok(false);
    }
    if (found.risky || found.running > 0) && !yes {
        let what = match found.running {
            0 => "remove it anyway".to_owned(),
            n => format!("stop {n} and remove it"),
        };
        println!(
            "not removed: --yes to {what}; a snapshot keeps its commits, uncommitted \
             changes and untracked files for 30 days"
        );
        return Ok(false);
    }
    let action = Action::RemoveWorktree {
        worktree,
        token,
        delete_branch,
        policy: chasm_protocol::RemovalPolicy::Manual { allow_processes },
    };
    match ctx
        .chasmd
        .act_with_id(chasm_client::new_action_id(), action)?
    {
        ActResult::Done { created, .. } => {
            match created {
                Some(Created::Removed {
                    snapshot, branch, ..
                }) => {
                    println!("removed {name}; restore it with: chasm worktree restore {snapshot}");
                    if let chasm_protocol::RemovedBranch::NotDeleted { name, reason } = branch {
                        println!("its branch {name} wasn't deleted: {reason}");
                    }
                }
                _ => println!("removed {name}"),
            }
            Ok(true)
        }
        // Nothing was deleted or stopped past what the new inspection shows.
        ActResult::Rejected {
            reason:
                Rejection::WorktreeChanged {
                    changes,
                    inspection,
                    ..
                },
        } => {
            println!(
                "not removed: it changed since it was checked: {}",
                changes.join(", ")
            );
            match inspection {
                Some(inspection) => {
                    print!("{}", review(&ctx.agents, &inspection, delete_branch).text);
                    if inspection.token.is_some() {
                        println!("run it again to remove it as it is now");
                    }
                }
                None => println!("run it again to remove it as it is now"),
            }
            Ok(false)
        }
        ActResult::Rejected { reason } => bail!("not removed: {}", rejection(&reason)),
    }
}

/// What the removal loses and stops, as the remove sheet shows it.
struct Review {
    text: String,
    /// Work exists only in the worktree.
    risky: bool,
    /// What it stops: agents mid-turn or waiting, their tasks, commands in
    /// terminals.
    running: usize,
    /// Processes chasm didn't start work there.
    outside: bool,
}

fn review(agents: &Agents, i: &chasm_protocol::WorktreeInspection, delete_branch: bool) -> Review {
    use std::fmt::Write as _;
    let commits = i.commits_lost(delete_branch);
    let mut text = String::new();
    let mut parts = Vec::new();
    if !i.changed.is_empty() {
        parts.push(format!("{} uncommitted", i.changed.len()));
    }
    if !i.untracked.is_empty() {
        parts.push(format!("{} untracked", i.untracked.len()));
    }
    if !i.ignored.is_empty() {
        parts.push(plural(i.ignored.len(), "ignored file", "ignored files"));
    }
    if commits > 0 {
        parts.push(plural(
            commits as usize,
            "unpushed commit",
            "unpushed commits",
        ));
    }
    let risky = !parts.is_empty();
    if !i.conflicted.is_empty() {
        let _ = writeln!(
            text,
            "merge conflicts, which a snapshot can't keep; resolve them to remove it: {}",
            i.conflicted.join(", ")
        );
    }
    match risky {
        false if !i.conflicted.is_empty() => {}
        false => {
            let _ = writeln!(
                text,
                "nothing to lose: no local changes, and {}",
                i.commits_kept()
            );
        }
        true => {
            let _ = writeln!(text, "only here: {}", parts.join(" · "));
            if let Some(published) = i.commits_published() {
                let _ = writeln!(text, "  ↑ {published}");
            }
        }
    }
    if let Some(merge) = i.merge.as_ref().filter(|m| m.merged_differs())
        && let Some(pr) = &merge.pr
    {
        let _ = writeln!(text, "HEAD differs from merged PR #{}", pr.number);
    }
    for (paths, key, what) in [
        (&i.changed, "M", "uncommitted"),
        (&i.untracked, "?", "untracked"),
        (&i.ignored, "!", "ignored, not kept by the snapshot"),
    ] {
        for path in paths.iter().take(PATHS_SHOWN) {
            let _ = writeln!(text, "  {key} {path}  ({what})");
        }
        if paths.len() > PATHS_SHOWN {
            let _ = writeln!(text, "  {key} and {} more", paths.len() - PATHS_SHOWN);
        }
    }
    if commits > 0 {
        let _ = writeln!(
            text,
            "  ↑ {} {}",
            plural(commits as usize, "commit", "commits"),
            commits_where(i)
        );
        for c in &i.unpushed {
            let _ = writeln!(
                text,
                "    {} {}",
                c.oid.chars().take(7).collect::<String>(),
                c.subject
            );
        }
    }
    let mut running = Vec::new();
    for a in &i.agents {
        let name = agents.name(a.session);
        match a.state {
            chasm_protocol::WorktreeAgentState::Working {} => {
                running.push(format!("{name} (agent, mid-turn)"))
            }
            chasm_protocol::WorktreeAgentState::Waiting {} => {
                running.push(format!("{name} (agent, waiting for you)"))
            }
            chasm_protocol::WorktreeAgentState::Idle {} => {}
        }
        if a.queued > 0 {
            let queued = plural(a.queued as usize, "queued prompt", "queued prompts");
            running.push(format!("{name} ({queued}, dropped)"));
        }
        for task in &a.tasks {
            running.push(format!("{task} (started by an agent)"));
        }
    }
    for t in &i.terminals {
        if !t.running.is_empty() {
            running.push(format!("{} (in a shell)", t.running.join(", ")));
        }
    }
    if !running.is_empty() {
        let _ = writeln!(text, "stops: {}", running.join("; "));
    }
    let idle: Vec<String> = i
        .agents
        .iter()
        .filter(|a| {
            a.state == chasm_protocol::WorktreeAgentState::Idle {}
                && a.tasks.is_empty()
                && a.queued == 0
        })
        .map(|a| agents.name(a.session))
        .collect();
    if !idle.is_empty() {
        let _ = writeln!(text, "settles: {}", idle.join(", "));
    }
    if !i.processes.is_empty() {
        let _ = writeln!(
            text,
            "processes chasm didn't start, which removing it leaves running:"
        );
        for p in &i.processes {
            let children = match p.children {
                0 => String::new(),
                n => format!(" +{}", plural(n as usize, "child", "children")),
            };
            let _ = writeln!(text, "  {} {}{children}  ({})", p.pid, p.name, p.cwd);
        }
    }
    if i.processes_incomplete {
        text.push_str("some processes couldn't be read\n");
    }
    Review {
        text,
        risky,
        running: running.len(),
        outside: !i.processes.is_empty(),
    }
}

/// Where the commits only a worktree keeps are: on its branch alone, or
/// on no branch.
fn commits_where(i: &chasm_protocol::WorktreeInspection) -> String {
    match &i.branch {
        Some(branch) => format!("only on {branch}, on no remote"),
        None => "on no branch or remote".to_owned(),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn fetch_error(e: &FetchError) -> String {
    match e {
        FetchError::Internal { message } => message.clone(),
        other => format!("{other:?}"),
    }
}

#[allow(clippy::too_many_arguments)]
fn new(
    ctx: &mut Ctx<'_>,
    text: &str,
    branch: Option<String>,
    worktree: Option<String>,
    project: Option<String>,
    harness: Harness,
    wait: &Wait,
    json: bool,
) -> Result<ExitCode> {
    let target: WorktreeRef = match (branch, worktree) {
        (Some(name), _) => {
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
            return new_worktree(ctx, project, name, text, harness, wait, json);
        }
        (None, Some(worktree)) => ctx
            .agents
            .worktree(&worktree)
            .map_err(anyhow::Error::msg)?
            .clone(),
        (None, None) => ctx.here()?,
    };
    let created = ctx.act(Action::NewSession {
        cwd: target.path.clone(),
        harness,
        project: Some(ProjectId(target.project.0.clone())),
        resume: None,
        fork: false,
        ask_approvals: false,
    })?;
    let Some(Created::Session { session }) = created else {
        bail!("unexpected result {created:?}");
    };
    ctx.refresh()?;
    let agent = ctx.agent(session)?;
    if json && !wait.wait {
        println!(
            "{}",
            serde_json::json!({ "agent": agent.address, "session": session })
        );
    } else {
        println!("started {}", agent.address);
    }
    let code = send(ctx, &agent, text, SendMode::Queue, wait, json)?;
    Ok(code)
}

/// Creates worktree `name` with an agent whose first prompt is `text`:
/// chasmd holds the prompt until the worktree's setup ends, so a failed
/// hook's retry or continue still delivers it.
fn new_worktree(
    ctx: &mut Ctx<'_>,
    project: ProjectId,
    name: String,
    text: &str,
    harness: Harness,
    wait: &Wait,
    json: bool,
) -> Result<ExitCode> {
    let from = me();
    let text = match from {
        Some(from) => chasm_model::agent_message_header(&ctx.agents.name(from)) + text,
        None => text.to_owned(),
    };
    let id = chasm_client::new_action_id();
    let action = Action::CreateWorktree {
        project,
        name,
        pr: None,
        base: None,
        prompt: Some(text),
        agent: true,
        harness,
        from,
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
        ActResult::Done { created, .. } => bail!("unexpected result {created:?}"),
        ActResult::Rejected { reason } => {
            let mut message = rejection(&reason);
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
    if json && !wait.wait {
        println!(
            "{}",
            serde_json::json!({ "agent": agent.address, "session": session })
        );
    } else {
        println!("started {}", agent.address);
    }
    // The prompt may have been delivered, and its turn run, before the
    // watch starts: it reads the timeline from the start.
    let watch = wait
        .wait
        .then(|| wait::Watch::follow_new(&mut ctx.chasmd, session));
    report_sent(ctx, &agent, id, "sent", watch, wait, json)
}

/// Continues an ended agent, or a past session from history.
fn resume(ctx: &mut Ctx<'_>, reference: &str) -> Result<()> {
    if let Some((harness, native_id)) = crate::history::history_ref(reference) {
        return crate::history::resume(ctx, harness, native_id);
    }
    let agent = ctx.resolve(reference)?;
    if agent.settled() {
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
        other => bail!("unexpected response {other:?}"),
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
        assert!(parse_duration("m").is_err());
    }

    #[test]
    fn the_list_leads_with_titles_and_names_no_session_by_its_id() {
        let line = |title: Option<&str>, address: &str, you| Line {
            title: title.map(Into::into),
            status: "idle".into(),
            age: "2m".into(),
            address: address.into(),
            you,
        };
        let table = table(&[
            line(Some("fix the\nthing"), "acme/main", false),
            line(None, "01kc22ddhy", true),
            line(Some("  "), "acme/x", false),
            line(Some("修复"), "acme/y", false),
        ]);
        assert_eq!(
            table,
            [
                "  fix the…     idle    2m ago  acme/main",
                "  New session  idle    2m ago  01kc22ddhy  (you)",
                "  New session  idle    2m ago  acme/x",
                "  修复         idle    2m ago  acme/y",
            ]
        );
    }
}
