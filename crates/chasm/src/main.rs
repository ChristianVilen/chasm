use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::{Child, ExitCode};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use chasm_client::ctl::{self, Phase, Response};
use chasm_client::{Config, Incompatible, Replace, Upgrade};
use chasm_core::channel::ChannelPaths;
use chasm_core::daemon::{self, ALREADY_RUNNING};
use chasm_protocol::{ClientKind, Refusal};
use chasm_run::session_dir;

mod act;
mod agent;
mod browser;
mod closed_stdout;
mod config;
mod fold;
mod chasmd;
mod history;
mod launch_agent;
mod layout;
mod pane;
mod peek;
mod search;
mod secret;
mod terminal;
mod update;
mod watch;
mod worktree;

const START_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Parser)]
#[command(name = "chasm", about = "Agent session manager")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Request a temporary credential file from the current chat
    #[command(subcommand)]
    Secret(secret::Command),
    /// Inspect and control chasm from scripts, agents and tests
    #[command(subcommand)]
    Ctl(Ctl),
    /// List, read, message, wait on, start and control agents
    Agent(agent::AgentCmd),
    /// Search and read past sessions of every harness
    History(history::HistoryCmd),
    /// Run commands in terminal tabs or splits, and list, read or close terminals
    Terminal(terminal::Terminal),
    /// Inspect and arrange the panes of a worktree
    Pane(pane::Pane),
    /// Show a local web page in a chat split
    #[command(subcommand)]
    Browser(browser::Command),
    /// List and restore removed worktrees
    #[command(subcommand)]
    Worktree(worktree::UserWorktree),
    /// Find, check and show the config file, `config.yaml`
    #[command(subcommand)]
    Config(config::ConfigCmd),
    /// Print a guide for agents using chasm: by default the one on agents,
    /// history and terminals; `coordinator` for running work across agents,
    /// `merge` or `rebase` for working on the current branch
    Skill {
        #[arg(value_enum)]
        topic: Option<SkillTopic>,
    },
    /// Read chasm's docs: the index of pages, a page, or one section of a
    /// page as `<page>#<section>`
    Docs {
        /// The page, or the page and section as `<page>#<section>`
        page: Option<String>,
        /// Print the sections that contain every one of these words
        #[arg(long, value_name = "WORDS", conflicts_with = "page")]
        search: Option<String>,
    },
    /// Install the latest chasm release over this installation, after
    /// showing its release notes, and restart chasmd into it; agents and
    /// terminals keep running
    Update(update::UpdateCmd),
    /// Print the release notes of this chasm and the releases before it
    Changelog(update::ChangelogCmd),
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Split {
    Right,
    Left,
    Up,
    Down,
}

impl From<Split> for chasm_protocol::layout::Direction {
    fn from(split: Split) -> Self {
        match split {
            Split::Right => Self::Right,
            Split::Left => Self::Left,
            Split::Up => Self::Up,
            Split::Down => Self::Down,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SkillTopic {
    Coordinator,
    Merge,
    Rebase,
}

#[derive(Subcommand)]
enum Ctl {
    /// Print the resolved channel and its directories
    Channel,
    /// List the channel's panic reports, newest first: time, binary, the
    /// report's first line and its path. macOS's own reports of chasm
    /// crashes that aren't panics (abort, SIGSEGV), from
    /// ~/Library/Logs/DiagnosticReports for every channel, follow
    Crashes,
    /// Start the channel's chasmd detached and wait until it has recovered
    Start,
    /// Print the running chasmd's recovery state
    Status,
    /// Stop the channel's chasmd, leaving its shims running
    Stop,
    /// Stop the channel's chasmd and start it again, leaving its shims
    /// running; waits until the new one has recovered
    Restart,
    /// Replace the channel's chasmd with this build's if it runs an older
    /// build, leaving its shims running; waits until the new one has
    /// recovered. A chasmd of this build or a newer one stays
    Upgrade {
        /// Also start chasmd if none runs
        #[arg(long)]
        start: bool,
    },
    /// Run chasmd's retention pass now and print what it deleted
    Prune,
    /// Stop the agents idle for `agents.idle_stop` now, and print their
    /// sessions
    IdleStop {
        /// Act as of this time, in ms since the epoch, rather than now
        #[arg(long)]
        now_ms: Option<i64>,
    },
    /// Continue the next session whose turn a rate limit failed, if one is
    /// due, and print it
    AutoContinue {
        /// Act as of this time, in ms since the epoch, rather than now
        #[arg(long)]
        now_ms: Option<i64>,
    },
    /// Look at the heartbeats now: wake the agents whose time has come
    Heartbeats {
        /// Act as of this time, in ms since the epoch, rather than now
        #[arg(long)]
        now_ms: Option<i64>,
    },
    /// Print what the processes of chasm's agents and terminals, and those
    /// working in its worktrees, use: one line per job
    Jobs {
        /// Sample every job now rather than print the latest sample
        #[arg(long)]
        fresh: bool,
        /// Print the snapshot as JSON
        #[arg(long)]
        json: bool,
    },
    /// Manage the LaunchAgent that starts the channel's chasmd at login
    #[command(subcommand)]
    LaunchAgent(launch_agent::LaunchAgent),
    /// Start agent sessions
    #[command(subcommand)]
    Session(Session),
    /// Write one JSON line to the stdin of a session's current run
    SendRaw {
        session: String,
        /// One JSON value, on one line
        json: String,
    },
    /// Print the output lines of a session's current run
    Tail {
        session: String,
        /// Keep printing new lines until the run ends
        #[arg(short, long)]
        follow: bool,
        /// Start at this out.bin offset
        #[arg(long, default_value_t = 0)]
        from: u64,
    },
    /// Print a session's timeline items
    Timeline { session: String },
    /// Print a session's live state as JSON
    Live { session: String },
    /// Print a session's hover preview as JSON: its latest prompt and
    /// assistant text, and what blocks it, without marking it seen
    Peek { session: String },
    /// Search every harness's past sessions, as the app's ⌘K does, and
    /// print the hits as JSON lines
    Search {
        /// Words to find; the last matches as a prefix
        query: Vec<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Continue a session whose current run has ended in a new run
    Resume { session: String },
    /// Stop a session's current run and what it left running; its end
    /// draws no attention. For debugging: archiving a session stops it
    #[command(hide = true)]
    StopRun {
        session: String,
        /// The run to stop, which must be the session's current run
        run: String,
    },
    /// Manage the projects shown in the sidebar
    #[command(subcommand)]
    Project(Project),
    /// See and change which profile owns each project and place
    #[command(subcommand)]
    Profile(ProfileCmd),
    /// Subscribe to a topic and print its snapshots and deltas as JSON lines
    Watch {
        /// `index`, `workspace`, `live:<session>` or `timeline:<session>`
        topic: String,
        /// A timeline's scope: `main` or `agent:<task>`
        #[arg(long, default_value = "main")]
        scope: String,
        /// Rows of a timeline's first snapshot
        #[arg(long, default_value_t = 50)]
        tail: u32,
    },
    /// Send an action, as the app does, and print its result as JSON
    Act(act::Act),
    /// Send a fetch, as the app does, and print its answer as JSON: the
    /// body, or `{"error": …}` and exit with failure
    Fetch {
        /// The request as JSON, such as
        /// `{"RewindPreview":{"session":"…","to":"…"}}`
        request: String,
    },
    /// Show and edit the window layouts chasmd stores
    Layout(layout::Layout),
    /// Inspect, list removed and remove worktrees
    #[command(subcommand)]
    Worktree(worktree::Worktree),
}

#[derive(Subcommand)]
enum Project {
    /// Register the git project containing a path; a directory in no
    /// repository as a folder project (agents and shells, no worktrees),
    /// and the home directory as Home
    Add { path: PathBuf },
    /// Make a new project: a new directory with git set up in it and an
    /// empty first commit, registered as a project. Prints it as `add`
    /// does
    New {
        /// A name, made in the root new projects go in, or a path
        target: String,
        /// The directory to make a named project in, needed when there
        /// are several roots
        #[arg(long)]
        root: Option<PathBuf>,
        /// Set git up in the existing folder there instead; its files
        /// stay untracked
        #[arg(long)]
        init: bool,
    },
    /// Read every project's worktrees again
    Refresh,
}

#[derive(Subcommand)]
enum ProfileCmd {
    /// List the profiles, each project's and place's profile, and rows of
    /// profiles the config no longer has
    List,
    /// Move the project holding a path to another profile; its sessions
    /// keep theirs. Refused while an agent of it works, or a shell or
    /// worktree operation of it is open
    Move { path: PathBuf, profile: String },
    /// Choose the profile of a directory outside every profile's roots,
    /// or of a project yet to have one
    Place { path: PathBuf, profile: String },
}

#[derive(Subcommand)]
enum Session {
    /// Start a session with an agent run, and print its IDs
    New {
        /// The run's working directory
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        /// The agent it runs: claude, agy, pi or codex
        #[arg(long, default_value = "claude")]
        harness: chasm_model::Harness,
        /// Have the agent ask before it runs a tool (agy runs them without
        /// asking otherwise)
        #[arg(long)]
        ask_approvals: bool,
    },
    /// Print what chasmd knows of a session for a bug report, one fact per
    /// line: its harness, model, worktree, transcript, runs and chasm's
    /// paths. No environment values or file contents
    Info {
        /// A session id, or `current` for the session chasm runs this in
        session: String,
        /// Print it as JSON
        #[arg(long)]
        json: bool,
    },
}

/// Prints the docs index, a page or section, or search results.
fn docs(page: Option<&str>, search: Option<&str>) -> ExitCode {
    let shown = match (page, search) {
        (_, Some(query)) => Ok(chasm_docs::search(query)),
        (Some(page), None) => chasm_docs::show(page),
        (None, None) => Ok(chasm_docs::index()),
    };
    match shown {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("chasm docs: {message}");
            ExitCode::FAILURE
        }
    }
}

/// How often `tail --follow` asks for new lines.
const TAIL_POLL: Duration = Duration::from_millis(200);

fn main() -> Result<ExitCode> {
    chasm_core::startup("chasm", chasm_build::BUILD_ID);
    closed_stdout::install();
    run().inspect_err(closed_stdout::check)
}

fn run() -> Result<ExitCode> {
    let command = Cli::try_parse()
        .unwrap_or_else(|error| {
            if std::env::args_os().nth(1).is_some_and(|s| s == "secret") && error.use_stderr() {
                eprintln!("usage: chasm secret request NAME --purpose PURPOSE");
                std::process::exit(2);
            }
            error.exit()
        })
        .command;
    if let Commands::Secret(cmd) = command {
        return Ok(secret::run(cmd));
    }
    if let Commands::Skill { topic } = command {
        print!(
            "{}",
            match topic {
                None => chasm_core::skill::BODY,
                Some(SkillTopic::Coordinator) => chasm_core::skill::COORDINATOR,
                Some(SkillTopic::Merge) => chasm_core::skill::MERGE,
                Some(SkillTopic::Rebase) => chasm_core::skill::REBASE,
            }
        );
        return Ok(ExitCode::SUCCESS);
    }
    if let Commands::Docs { page, search } = command {
        return Ok(docs(page.as_deref(), search.as_deref()));
    }
    if let Commands::Changelog(cmd) = &command {
        return Ok(update::changelog(cmd));
    }
    let paths = ChannelPaths::current()?;
    let ctl = match command {
        Commands::Ctl(ctl) => ctl,
        Commands::Secret(_)
        | Commands::Skill { .. }
        | Commands::Docs { .. }
        | Commands::Changelog(_) => {
            unreachable!("handled above")
        }
        Commands::Update(cmd) => return update::run(&paths, &cmd),
        Commands::Agent(cmd) => return agent::run(&paths, cmd),
        Commands::History(cmd) => {
            history::run(&paths, cmd)?;
            return Ok(ExitCode::SUCCESS);
        }
        Commands::Pane(p) => return pane::run(&paths, p),
        Commands::Terminal(t) => {
            return terminal::run(&paths, t);
        }
        Commands::Browser(cmd) => {
            browser::run(&paths, cmd)?;
            return Ok(ExitCode::SUCCESS);
        }
        Commands::Worktree(w) => {
            return Ok(exit_code(worktree::run_user(&paths, w)?));
        }
        Commands::Config(c) => {
            return Ok(exit_code(config::run(&paths, c)?));
        }
    };
    match ctl {
        Ctl::Channel => {
            println!("channel={}", paths.channel);
            println!("data_dir={}", paths.data_dir.display());
            println!("runtime_dir={}", paths.runtime_dir.display());
        }
        Ctl::Crashes => crashes(&paths)?,
        Ctl::Start => start(&paths)?,
        Ctl::Status => match status(&paths)? {
            Some(status) => {
                print!("{}", status.to_lines());
                if status.outbox != ctl::OutboxCounts::default() {
                    print_outbox(&paths)?;
                }
            }
            None => {
                eprintln!("chasmd is not running on channel {}", paths.channel);
                return Ok(ExitCode::FAILURE);
            }
        },
        Ctl::Stop => stop(&paths)?,
        Ctl::Restart => restart(&paths)?,
        Ctl::Upgrade { start } => upgrade(&paths, start)?,
        Ctl::Prune => match request(&paths, ctl::Request::Prune)? {
            Response::Pruned(pruned) => println!("{pruned}"),
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::IdleStop { now_ms } => match request(&paths, ctl::Request::IdleStop { now_ms })? {
            Response::IdleStopped(sessions) => sessions.iter().for_each(|s| println!("{s}")),
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::AutoContinue { now_ms } => {
            match request(&paths, ctl::Request::AutoContinue { now_ms })? {
                Response::AutoContinued(session) => session.iter().for_each(|s| println!("{s}")),
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Heartbeats { now_ms } => match request(&paths, ctl::Request::Heartbeats { now_ms })? {
            Response::HeartbeatsRan => {}
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::Jobs { fresh, json } => match request(&paths, ctl::Request::Jobs { fresh })? {
            Response::Jobs(None) => bail!("chasmd hasn't sampled its jobs yet"),
            Response::Jobs(Some(snapshot)) if json => {
                println!("{}", serde_json::to_string_pretty(&snapshot)?);
            }
            Response::Jobs(Some(snapshot)) => print!("{}", jobs_lines(&snapshot)),
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::LaunchAgent(command) => launch_agent::run(&paths, command)?,
        Ctl::Session(Session::New {
            cwd,
            harness,
            ask_approvals,
        }) => {
            let cwd = std::path::absolute(&cwd)?;
            match request(
                &paths,
                ctl::Request::SessionNew {
                    cwd,
                    harness,
                    ask_approvals,
                },
            )? {
                Response::SessionStarted {
                    session_id,
                    run_id,
                    state,
                } => {
                    println!("session={session_id}");
                    println!("run={run_id}");
                    println!("state={state:?}");
                }
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Session(Session::Info { session, json }) => {
            let session = match session.as_str() {
                "current" => std::env::var(chasm_core::SESSION_ENV)
                    .map_err(|_| anyhow::anyhow!("chasm doesn't run this in a session"))?,
                _ => session,
            };
            let session = (session.parse())
                .map_err(|e| anyhow::anyhow!("{session:?} isn't a session id: {e}"))?;
            if !act::session_info(&paths, session, json)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::SendRaw { session, json } => {
            let nonce = session_dir::new_run_token()?;
            let request = ctl::Request::SendRaw {
                session_id: session,
                json,
                nonce,
            };
            match self::request(&paths, request)? {
                Response::Sent { intent_id, run_id } => {
                    println!("intent={intent_id}");
                    println!("run={run_id}");
                }
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Tail {
            session,
            follow,
            from,
        } => return tail(&paths, &session, follow, from),
        Ctl::Timeline { session } => {
            let mut stdout = io::BufWriter::new(io::stdout().lock());
            let mut conn = None;
            let mut after = None;
            loop {
                let request = ctl::Request::Timeline {
                    session_id: session.clone(),
                    after_seq: after,
                };
                let Response::Timeline(page) = ask(&paths, &mut conn, &request)? else {
                    bail!("unexpected response");
                };
                let Some((last, _)) = page.items.last() else {
                    break;
                };
                after = Some(*last);
                for (seq, item) in &page.items {
                    writeln!(stdout, "{}", ctl::item_text(*seq, item))?;
                }
                // Each page shows before the next is asked for.
                stdout.flush()?;
            }
            stdout.flush()?;
        }
        Ctl::Live { session } => {
            match request(
                &paths,
                ctl::Request::Live {
                    session_id: session,
                },
            )? {
                Response::Live(live) => println!("{}", serde_json::to_string_pretty(&live)?),
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Peek { session } => {
            if !peek::run(&paths, &session)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Search { query, limit } => search::run(&paths, &query.join(" "), limit)?,
        Ctl::Worktree(command) => {
            if !worktree::run(&paths, command)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Resume { session } => {
            match request(
                &paths,
                ctl::Request::Resume {
                    session_id: session,
                },
            )? {
                Response::Resumed {
                    run_id,
                    state,
                    check,
                } => {
                    println!("run={run_id}");
                    println!("state={state:?}");
                    println!("check={check:?}");
                }
                Response::ResumeBlocked { check, detail } => {
                    eprintln!("chasm: resume blocked ({check:?}): {detail}");
                    return Ok(ExitCode::FAILURE);
                }
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::StopRun { session, run } => match request(
            &paths,
            ctl::Request::StopRun {
                session_id: session,
                run_id: run,
            },
        )? {
            Response::StopRequested(requested) => println!("{requested:?}"),
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::Project(project @ (Project::Add { .. } | Project::New { .. })) => {
            let asked = match project {
                Project::Add { path } => ctl::Request::ProjectAdd {
                    path: std::path::absolute(&path)?,
                },
                Project::New { target, root, init } => ctl::Request::ProjectNew {
                    target: project_target(&target)?,
                    root: match root {
                        Some(r) => Some(std::path::absolute(expand_home(&r.to_string_lossy())?)?),
                        None => None,
                    },
                    init,
                },
                Project::Refresh => unreachable!("matched above"),
            };
            match request(&paths, asked)? {
                Response::ProjectAdded {
                    project_id,
                    kind,
                    name,
                    root,
                    worktrees,
                } => {
                    println!("project={project_id}");
                    println!("kind={kind}");
                    println!("name={name}");
                    println!("root={root}");
                    for worktree in worktrees {
                        println!("worktree={worktree}");
                    }
                }
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Project(Project::Refresh) => match request(&paths, ctl::Request::ProjectRefresh)? {
            Response::Done => {}
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::Profile(ProfileCmd::List) => match request(&paths, ctl::Request::Profiles)? {
            Response::Profiles(report) => print_profiles(&report),
            other => bail!("unexpected response {other:?}"),
        },
        Ctl::Profile(ProfileCmd::Move { path, profile }) => {
            let path = std::path::absolute(&path)?;
            match request(&paths, ctl::Request::ProfileMove { path, profile })? {
                Response::ProfileMoved(moved) => println!(
                    "{}: {} -> {}",
                    moved.root,
                    moved.from.as_deref().unwrap_or("(none)"),
                    moved.to
                ),
                other => bail!("unexpected response {other:?}"),
            }
        }
        Ctl::Profile(ProfileCmd::Place { path, profile }) => {
            let path = std::path::absolute(&path)?;
            match request(
                &paths,
                ctl::Request::ProfilePlace {
                    path,
                    profile: profile.clone(),
                },
            )? {
                Response::ProfilePlaced(ctl::ProfilePlaced::Project { root }) => {
                    println!("project {root}: {profile}")
                }
                Response::ProfilePlaced(ctl::ProfilePlaced::Place { path }) => {
                    println!("{path}: {profile}")
                }
                other => bail!("unexpected response {other:?}"),
            }
        }
        Ctl::Watch { topic, scope, tail } => watch::run(&paths, &topic, &scope, tail)?,
        Ctl::Act(a) => {
            if !act::run(&paths, a)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Fetch { request } => {
            if !act::fetch(&paths, serde_json::from_str(&request)?)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Layout(l) => {
            if !layout::run(&paths, l)? {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// A jobs snapshot as `key=value` lines: the host, one per job, then one
/// per removed worktree a stray works in.
fn jobs_lines(s: &chasm_protocol::JobsSnapshot) -> String {
    use std::fmt::Write as _;
    let opt = |v: Option<String>| v.unwrap_or_else(|| "-".into());
    let mut out = String::new();
    let _ = writeln!(
        out,
        "sampled_at_ms={} cpus={} memory={} used={} pressure={}",
        s.sampled_at_ms,
        s.host.cpus,
        s.host.memory,
        opt(s.host.used.map(|u| u.to_string())),
        opt(s
            .host
            .pressure
            .map(|p| format!("{p:?}").trim_end_matches(" {}").to_lowercase())),
    );
    for j in &s.jobs {
        let owner = match &j.owner {
            chasm_protocol::JobOwner::Agent { session } => format!("agent:{session}"),
            chasm_protocol::JobOwner::Terminal { terminal } => format!("terminal:{terminal}"),
            chasm_protocol::JobOwner::Stray {} => "stray".into(),
        };
        let role = format!("{:?}", j.role)
            .trim_end_matches(" {}")
            .to_lowercase();
        let pct = |v: Option<f32>| opt(v.map(|v| format!("{v:.1}")));
        let _ = write!(
            out,
            "job owner={owner} role={role} pid={} start_us={} pgid={} procs={} cpu={} cpu5={} \
             footprint={}",
            j.pid,
            j.start_us,
            j.pgid,
            j.procs.len(),
            pct(j.cpu),
            pct(j.cpu5),
            j.footprint,
        );
        if let Some(w) = &j.worktree {
            let _ = write!(out, " worktree={:?}", w.path);
        }
        if j.growing {
            let _ = write!(out, " growing=true");
        }
        if let Some(r) = &j.runaway {
            let kind = format!("{:?}", r.kind)
                .trim_end_matches(" {}")
                .to_lowercase();
            let _ = write!(
                out,
                " runaway={kind} since_ms={} over={:.2}",
                r.since_ms, r.over
            );
        }
        if j.dismissed {
            let _ = write!(out, " dismissed=true");
        }
        if !j.ports.is_empty() {
            let ports: Vec<String> = (j.ports.iter())
                .map(|p| {
                    let kind = match p.web {
                        Some(true) => "web",
                        Some(false) => "other",
                        None => "unknown",
                    };
                    format!("{}:{kind}", p.port)
                })
                .collect();
            let _ = write!(out, " ports={}", ports.join(","));
        }
        let _ = writeln!(out, " command={:?}", j.command);
    }
    for g in &s.removed {
        let _ = writeln!(
            out,
            "removed worktree={:?} branch={}",
            g.worktree.path,
            opt(g.branch.clone())
        );
    }
    out
}

/// Prints `chasm ctl profile list`.
/// `chasm ctl project new`'s target as chasmd takes it: a path made
/// absolute, `~` expanded, or a bare name as typed.
fn project_target(target: &str) -> anyhow::Result<String> {
    if !target.contains('/') && !matches!(target, "." | ".." | "~") {
        return Ok(target.to_owned());
    }
    let path = std::path::absolute(expand_home(target)?)?;
    path.into_os_string()
        .into_string()
        .map_err(|p| anyhow::anyhow!("{} is not UTF-8", p.display()))
}

/// `path` with a leading `~` for the home directory, as a shell expands
/// it unquoted.
fn expand_home(path: &str) -> anyhow::Result<PathBuf> {
    if path != "~" && !path.starts_with("~/") {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::home_dir().context("no home directory")?;
    Ok(chasm_config::expand_home(path, &home))
}

fn print_profiles(report: &ctl::ProfileReport) {
    if report.profiles.is_empty() {
        println!("no profiles are configured");
    } else {
        println!("profiles: {}", report.profiles.join(", "));
    }
    for (root, profile) in &report.projects {
        println!(
            "project {root}: {}",
            profile.as_deref().unwrap_or("(to choose)")
        );
    }
    for (path, profile) in &report.places {
        println!("place {path}: {profile}");
    }
    if !report.unknown.is_empty() {
        println!("{}", report.unknown);
    }
}

/// Sends one request to the running chasmd, failing on its `Error`.
fn request(paths: &ChannelPaths, request: ctl::Request) -> Result<Response> {
    respond(paths, ctl::request(paths, &request))
}

/// Sends a request that changes nothing on `session`, connecting it first
/// if it is `None` and keeping it for the next request if it answered,
/// failing on its `Error`.
fn ask(
    paths: &ChannelPaths,
    session: &mut Option<ctl::Session>,
    request: &ctl::Request,
) -> Result<Response> {
    let mut result = exchange(paths, session, request);
    // chasmd can drop a connection, as one exiting does: the request, which
    // changes nothing, goes again on a new one.
    if result.as_ref().is_err_and(gone) {
        result = exchange(paths, session, request);
    }
    respond(paths, result)
}

/// One request on `session`, connected first if it is `None`; the session
/// stays only if it answered.
fn exchange(
    paths: &ChannelPaths,
    session: &mut Option<ctl::Session>,
    request: &ctl::Request,
) -> io::Result<Response> {
    let mut connected = match session.take() {
        Some(connected) => connected,
        None => ctl::Session::connect(paths)?,
    };
    let response = connected.request(request)?;
    *session = Some(connected);
    Ok(response)
}

/// chasmd's response, or its `Error`, or why it couldn't answer.
fn respond(paths: &ChannelPaths, result: io::Result<Response>) -> Result<Response> {
    match result {
        Ok(Response::Error(e)) => bail!("{e}"),
        Ok(response) => Ok(response),
        Err(e) if not_running(&e) => bail!("chasmd is not running on channel {}", paths.channel),
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// Prints the current run's lines from `from` on, raw; with `follow`,
/// until that run has ended and every line is out, even if the session
/// goes on in another.
fn tail(paths: &ChannelPaths, session: &str, follow: bool, mut from: u64) -> Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut conn = None;
    let mut run = None;
    loop {
        let request = ctl::Request::Tail {
            session_id: session.to_owned(),
            from_offset: from,
            run_id: run.clone(),
        };
        let Response::Tail(tail) = ask(paths, &mut conn, &request)? else {
            bail!("unexpected response");
        };
        // In offset order, a skipped line's note where it would be.
        let mut skipped = tail.skipped.iter().peekable();
        for line in &tail.lines {
            while let Some(s) = skipped.next_if(|s| s.offset < line.offset) {
                stdout.flush()?;
                eprintln!("chasm: skipped a {}-byte line at {}", s.len, s.offset);
            }
            stdout.write_all(&line.bytes)?;
        }
        stdout.flush()?;
        for s in skipped {
            eprintln!("chasm: skipped a {}-byte line at {}", s.len, s.offset);
        }
        let more = tail.next_offset > from;
        from = tail.next_offset;
        run = Some(tail.run_id.clone());
        if let Some(ended) = &tail.ended {
            eprintln!("chasm: run {} ended: {ended:?}", tail.run_id);
            return Ok(ExitCode::SUCCESS);
        }
        if !follow {
            return Ok(ExitCode::SUCCESS);
        }
        if !more {
            std::thread::sleep(TAIL_POLL);
        }
    }
}

/// The running chasmd's status, or `None` if none answers.
fn status(paths: &ChannelPaths) -> Result<Option<ctl::Status>> {
    match probe(paths)? {
        Probe::Running(status) => Ok(Some(status)),
        Probe::NotRunning => Ok(None),
        Probe::OtherProtocol(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// Prints each outbox row, a page at a time.
fn print_outbox(paths: &ChannelPaths) -> Result<()> {
    let mut session = ctl::Session::connect(paths).context("cannot reach chasmd")?;
    let mut after = 0;
    loop {
        let request = ctl::Request::Outbox {
            after,
            limit: ctl::OUTBOX_PAGE,
        };
        let page = match session.request(&request).context("cannot reach chasmd")? {
            Response::Outbox(page) => page,
            other => bail!(crate::unexpected("response", other)),
        };
        for entry in &page.entries {
            print!("{}", entry.to_line());
        }
        match page.next {
            Some(next) => after = next,
            None => return Ok(()),
        }
    }
}

/// What answers on the channel's socket.
enum Probe {
    Running(ctl::Status),
    NotRunning,
    /// A chasmd that refuses this build's protocol.
    OtherProtocol(io::Error),
}

fn probe(paths: &ChannelPaths) -> Result<Probe> {
    match ctl::request(paths, &ctl::Request::Status) {
        Ok(Response::Status(status)) => Ok(Probe::Running(status)),
        Ok(other) => bail!(crate::unexpected("response", other)),
        Err(e) if gone(&e) => Ok(Probe::NotRunning),
        Err(e) if matches!(ctl::Refused::of(&e), Some(Refusal::Protocol { .. })) => {
            Ok(Probe::OtherProtocol(e))
        }
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// This build as a client of chasmd.
pub(crate) fn config(paths: &ChannelPaths) -> Config {
    Config {
        channel: paths.channel.to_string(),
        kind: ClientKind::Ctl,
        build_id: chasm_build::BUILD_ID.to_owned(),
        build_seq: chasm_build::BUILD_SEQ,
    }
}

/// The exit status for a command that reports whether it succeeded.
fn exit_code(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The error for a reply of a kind the request can't produce.
pub(crate) fn unexpected(what: &str, got: impl std::fmt::Debug) -> anyhow::Error {
    anyhow::anyhow!("unexpected {what} {got:?}")
}

/// Handles the connection events every command treats alike: reports a
/// failed connection attempt and fails when chasmd won't serve this build.
pub(crate) fn connection_event(event: &chasm_client::Event) -> Result<()> {
    match event {
        chasm_client::Event::ConnectFailed(e) => eprintln!("chasm: cannot connect: {e}"),
        chasm_client::Event::State(chasm_client::ConnState::Incompatible(why)) => {
            bail!(incompatible(why))
        }
        _ => {}
    }
    Ok(())
}

/// Maps a failed fetch to an error naming what was fetched.
pub(crate) fn fetch_failed(what: &str, error: chasm_protocol::FetchError) -> anyhow::Error {
    use chasm_protocol::FetchError;
    match error {
        FetchError::Internal { message } => anyhow::anyhow!("{what} failed: {message}"),
        FetchError::Superseded {} => anyhow::anyhow!("{what} superseded"),
        other => anyhow::anyhow!("{what} failed: {other:?}"),
    }
}

/// Why chasmd won't serve this build, for an error.
pub(crate) fn incompatible(why: &Incompatible) -> String {
    match why {
        Incompatible::Refused(reason) => ctl::Refused(reason.clone()).to_string(),
        Incompatible::Protocol(protocol) => {
            format!("chasmd answered with protocol {protocol}, which this chasm doesn't speak")
        }
    }
}

/// Asks a chasmd that refuses this build's protocol to exit for it, as a
/// newer client replaces an older chasmd. Fails if chasmd refuses, being
/// newer.
fn replace_older(paths: &ChannelPaths) -> Result<()> {
    match chasm_client::shutdown_older(paths, &config(paths).hello()) {
        Ok(Upgrade::Welcomed | Upgrade::Asked) => Ok(()),
        Ok(Upgrade::Refused(reason)) => bail!("chasmd refused to stop for this build: {reason:?}"),
        Err(e) if gone(&e) => Ok(()),
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// Whether no chasmd listens on the channel's socket.
fn not_running(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Whether no chasmd answers: none listens, or the one there dropped the
/// connection, as one that is exiting does. Only for requests that change
/// nothing or that waiting on the lock confirms.
fn gone(e: &io::Error) -> bool {
    not_running(e)
        || matches!(
            e.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::NotConnected
        )
}

/// Asks chasmd to stop and waits until it has released the channel's lock,
/// so a `start` right after finds the channel free. A chasmd that holds
/// the lock but doesn't answer yet is asked once it does.
///
/// A chasmd that refuses this build's protocol is asked once to exit for it
/// with `ShutdownForUpgrade`.
fn stop(paths: &ChannelPaths) -> Result<()> {
    let stopped = stop_with(paths, || std::thread::sleep(Duration::from_millis(20)))?;
    println!("{}", if stopped { "stopped" } else { "not running" });
    Ok(())
}

/// [`stop`]'s loop, calling `between_polls` before each poll after the
/// first. Returns whether a chasmd was there to stop.
fn stop_with(paths: &ChannelPaths, mut between_polls: impl FnMut()) -> Result<bool> {
    let deadline = Instant::now() + START_TIMEOUT;
    let mut first = true;
    let mut asked = false;
    loop {
        let current = match probe(paths)? {
            Probe::Running(status) => Some(status),
            Probe::NotRunning => None,
            Probe::OtherProtocol(_) => {
                if !asked {
                    replace_older(paths)?;
                    asked = true;
                }
                first = false;
                None
            }
        };
        if current.is_none() && lock_free(paths)? {
            return Ok(!first);
        }
        first = false;
        if current.is_some_and(|s| !s.stopping) {
            match ctl::request(paths, &ctl::Request::Shutdown) {
                Ok(_) => {}
                Err(e) if gone(&e) => {}
                Err(e) => return Err(e).context("cannot reach chasmd"),
            }
        }
        if Instant::now() >= deadline {
            bail!("chasmd did not exit");
        }
        between_polls();
    }
}

/// Stops the chasmd that answers now, waits until it has let go of the
/// channel, and starts one as [`start`] does: under the LaunchAgent if one
/// is loaded. Only the chasmd first asked is stopped; one that took its
/// place meanwhile is the restart.
fn restart(paths: &ChannelPaths) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    let epoch = match probe(paths)? {
        Probe::Running(status) => Some(status.epoch),
        // `start` replaces one of another protocol.
        Probe::NotRunning | Probe::OtherProtocol(_) => None,
    };
    if let Some(epoch) = epoch {
        loop {
            // The old one is gone once the lock is free, or another
            // answers; it is asked until it says it is stopping.
            let asking = match probe(paths)? {
                Probe::Running(status) if status.epoch == epoch => !status.stopping,
                Probe::Running(_) | Probe::OtherProtocol(_) => break,
                Probe::NotRunning if lock_free(paths)? => break,
                Probe::NotRunning => false,
            };
            if asking {
                shutdown_epoch(paths, epoch)?;
            }
            if Instant::now() >= deadline {
                bail!("chasmd did not exit");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    start(paths)
}

/// Replaces a chasmd of an older build than this one, of this protocol or
/// another, with this build's, as an update's new CLI does: asks it to exit
/// (`ShutdownForUpgrade`), then starts this build's chasmd as [`start`] does
/// and waits until it serves ([`wait_serving`]). Shims keep running. With
/// `start_none`, also starts chasmd if none runs.
fn upgrade(paths: &ChannelPaths, start_none: bool) -> Result<()> {
    let ours = chasm_build::BUILD_ID;
    let old = match chasm_client::replace_older_build(paths, &config(paths).hello()) {
        Ok(Replace::Current {
            build_id,
            build_seq,
            phase,
        }) => {
            if build_seq > chasm_build::BUILD_SEQ {
                println!("chasmd runs {build_id}, newer than this build ({ours}); left running");
                return Ok(());
            }
            // A chasmd of this build that welcomed us must serve; one that
            // refused this build's protocol can't be this build.
            if phase.is_some() {
                wait_serving(paths)?;
            }
            println!("chasmd already runs {build_id}");
            return Ok(());
        }
        Ok(Replace::Asked { build_id }) => Some(build_id),
        Ok(Replace::Refused(reason)) => {
            bail!(
                "chasmd refused to stop for this build: {}",
                ctl::Refused(reason)
            )
        }
        Err(e) if gone(&e) && start_none => None,
        Err(e) if gone(&e) => {
            println!("not running");
            return Ok(());
        }
        Err(e) => return Err(e).context("cannot reach chasmd"),
    };
    start_with(paths, false)?;
    wait_serving(paths)?;
    let Probe::Running(status) = probe(paths)? else {
        bail!("chasmd stopped after starting");
    };
    match old {
        Some(old) => println!("replaced chasmd {old} with {ours} (pid {})", status.pid),
        None => println!("started chasmd {ours} (pid {})", status.pid),
    }
    Ok(())
}

/// Waits until the channel's chasmd is this build, by its build sequence,
/// and ready, for up to [`START_TIMEOUT`]. Fails at once for a chasmd of
/// another build or one that failed.
fn wait_serving(paths: &ChannelPaths) -> Result<()> {
    use chasm_protocol::{DaemonPhase, ServerMsg};
    let ours = chasm_build::BUILD_SEQ;
    let hello = config(paths).hello();
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        let waiting = match chasm_client::greet(paths, &hello) {
            Ok(ServerMsg::Welcome {
                build_id,
                build_seq,
                phase,
                ..
            }) => match phase {
                _ if build_seq != ours => bail!(
                    "the chasmd that runs is {build_id}, not this build ({}); \
                     is the LaunchAgent another installation's? See `chasm ctl launch-agent`",
                    chasm_build::BUILD_ID
                ),
                DaemonPhase::Ready {} => return Ok(()),
                DaemonPhase::Failed { errors } => {
                    bail!("chasmd {build_id} failed:\n  {}", errors.join("\n  "))
                }
                phase => format!("chasmd is {phase:?}"),
            },
            Ok(ServerMsg::Refused { reason }) => format!("chasmd refused: {}", ctl::Refused(reason)),
            Ok(other) => format!("chasmd answered {other:?}"),
            Err(e) => e.to_string(),
        };
        if Instant::now() >= deadline {
            bail!("chasmd didn't become ready in {START_TIMEOUT:?}: {waiting}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Asks the chasmd of `epoch` to stop; one that answers for another epoch
/// stays.
fn shutdown_epoch(paths: &ChannelPaths, epoch: u64) -> Result<()> {
    match ctl::request(paths, &ctl::Request::ShutdownEpoch { epoch }) {
        Ok(_) => Ok(()),
        Err(e) if gone(&e) => Ok(()),
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

fn lock_free(paths: &ChannelPaths) -> Result<bool> {
    daemon::lock_free(paths).context("cannot check chasmd.lock")
}

/// Prints `chasm ctl crashes`.
fn crashes(paths: &ChannelPaths) -> Result<()> {
    let dir = paths.crashes_dir();
    let reports = chasm_core::crash::reports(&dir);
    if reports.is_empty() {
        println!("no panic reports in {}", dir.display());
    }
    for report in &reports {
        println!(
            "{}  {}  {}\n    {}",
            report.time,
            report.binary,
            report.first_line(),
            report.path.display()
        );
    }
    let home = std::env::home_dir().context("no home directory")?;
    let macos = chasm_core::crash::macos_reports(&home);
    if !macos.is_empty() {
        println!(
            "\nmacOS crash reports, all channels ({}):",
            home.join(chasm_core::crash::MACOS_REPORTS_DIR).display()
        );
    }
    for path in macos {
        println!("    {}", path.display());
    }
    Ok(())
}

/// Waits until a chasmd serving the channel has finished recovery, starting
/// one whenever nobody answers and the channel's lock is free: at first,
/// and again if the chasmd it was waiting for exits. A loaded LaunchAgent
/// starts it instead, asked again each [`KICK_AGAIN`] while nobody answers,
/// as launchd may not have seen a chasmd that just exited end. A chasmd that
/// refuses this build's protocol is asked once to exit for it, and
/// replaced.
fn start(paths: &ChannelPaths) -> Result<()> {
    start_with(paths, true)
}

/// [`start`], printing chasmd's status at the end if `report`.
fn start_with(paths: &ChannelPaths, report: bool) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    let log_path = paths.data_dir.join(daemon::LOG_FILE);
    let mut child: Option<Child> = None;
    let mut asked = false;
    // When the LaunchAgent was last asked to start chasmd.
    let mut kicked: Option<Instant> = None;
    loop {
        if let Some(chasmd) = &mut child
            && let Some(exit) = chasmd.try_wait()?
        {
            // Another chasmd holds the channel, starting or stopping.
            if exit.code() != Some(ALREADY_RUNNING) {
                bail!("chasmd exited with {exit}; see {}", log_path.display());
            }
            child = None;
        }
        // A stopping chasmd is about to let go of the channel.
        let current = match probe(paths)? {
            Probe::Running(status) => Some(status).filter(|s| !s.stopping),
            Probe::NotRunning => None,
            Probe::OtherProtocol(e) => {
                // A chasmd this start spawned that refuses is no older build.
                if child.is_some() {
                    return Err(e).context("the chasmd started speaks another protocol");
                }
                // Nor is one the LaunchAgent started once the channel was
                // free: its plist names another build's chasmd.
                if kicked.is_some() {
                    return Err(e).context(
                        "the LaunchAgent's chasmd speaks another protocol; \
                         reinstall it with `chasm ctl launch-agent install`",
                    );
                }
                if !asked {
                    replace_older(paths)?;
                    asked = true;
                }
                if Instant::now() >= deadline {
                    return Err(e).context("the chasmd of another protocol did not stop");
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        match &current {
            Some(status) if recovered(status) => {
                if report {
                    // One the LaunchAgent started was asked for.
                    if kicked.is_none() && child.as_ref().is_none_or(|c| c.id() != status.pid) {
                        println!("already running");
                    }
                    print!("{}", status.to_lines());
                }
                return Ok(());
            }
            Some(_) => {}
            None if child.is_none()
                && kicked.is_none_or(|at| at.elapsed() >= KICK_AGAIN)
                && lock_free(paths)? =>
            {
                // A loaded LaunchAgent starts chasmd under launchd.
                if daemon::kickstart_launch_agent(paths)? {
                    kicked = Some(Instant::now());
                } else {
                    child = Some(daemon::spawn_chasmd(paths)?);
                }
            }
            None => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "chasmd did not finish recovery on channel {}{}; see {}",
                paths.channel,
                blockers(current.as_ref()),
                log_path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How long [`start`] waits on a LaunchAgent it asked to start chasmd
/// before asking again.
const KICK_AGAIN: Duration = Duration::from_secs(1);

/// chasmd has finished recovery. A blocked run holds up only its own session
/// and may stay blocked for good, so it doesn't keep `start` waiting; the
/// printed status lists it as a blocker.
fn recovered(status: &ctl::Status) -> bool {
    status.phase == Phase::Ready
}

/// What a chasmd that isn't ready reports as keeping its scheduler off, as
/// a suffix for an error.
fn blockers(status: Option<&ctl::Status>) -> String {
    match status {
        Some(status) if !status.blockers.is_empty() => {
            format!(":\n  {}", status.blockers.join("\n  "))
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use chasm_core::channel::Channel;
    use chasm_core::daemon::DaemonLock;

    use super::*;

    /// Every `chasm` command the guides show parses.
    #[test]
    fn the_skill_s_commands_parse() {
        use clap::Parser as _;
        let guides = [
            chasm_core::skill::BODY,
            chasm_core::skill::COORDINATOR,
            chasm_core::skill::MERGE,
            chasm_core::skill::REBASE,
        ];
        let mut seen = 0;
        for guide in guides {
            let mut in_block = false;
            let mut here = 0;
            for line in guide.lines() {
                let line = line.trim();
                if line.starts_with("```") {
                    in_block = !in_block;
                    continue;
                }
                if !in_block || !line.starts_with("chasm ") {
                    continue;
                }
                // Drops a trailing comment and fills in placeholders.
                let command = line
                    .split("  #")
                    .next()
                    .unwrap()
                    .replace("<terminal-id>", "01JEB6R2A1B2C3D4E5F6G7H8J0");
                let words = shlex::split(&command).unwrap_or_else(|| panic!("{line}"));
                if let Err(e) = Cli::try_parse_from(&words) {
                    panic!("{line}: {e}");
                }
                here += 1;
            }
            assert!(!in_block, "unclosed code fence");
            assert!(here > 0, "a guide shows no chasm command");
            seen += here;
        }
        assert!(seen > 20, "{seen} commands");
    }

    #[test]
    fn a_blocked_run_doesnt_hold_up_start() {
        let mut status = ctl::Status {
            pid: 1,
            channel: "test".into(),
            epoch: 1,
            phase: Phase::Recovering,
            scheduler_enabled: false,
            build_id: None,
            blockers: vec!["recovering".into()],
            blocked_sessions: Vec::new(),
            stopping: false,
            keeping_awake: false,
            runs: Vec::new(),
            outbox: ctl::OutboxCounts::default(),
        };
        assert!(!recovered(&status));
        // Recovery done, one run blocked.
        status.phase = Phase::Ready;
        status.scheduler_enabled = true;
        status.blockers = vec!["run s/r is blocked".into()];
        status.blocked_sessions = vec!["s".into()];
        assert!(recovered(&status));
    }

    #[test]
    fn stop_waits_for_a_chasmd_that_holds_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let mut paths = ChannelPaths::new(Channel::parse("test").unwrap(), home.path(), 0);
        paths.runtime_dir = home.path().join("run");
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        std::fs::create_dir_all(&paths.runtime_dir).unwrap();
        // A chasmd that is exiting: it drops the connection, unlinks its
        // socket, and lets go of the lock last.
        let mut lock = Some(DaemonLock::try_acquire(&paths.data_dir).unwrap().unwrap());
        let socket = paths.socket_path(daemon::SOCKET).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let mut exiting = Some(std::thread::spawn(move || drop(listener.accept())));
        let mut polls = 0;
        let stopped = stop_with(&paths, || {
            polls += 1;
            assert!(lock.is_some(), "stop polled on after the lock was free");
            if let Some(exiting) = exiting.take() {
                exiting.join().unwrap();
                std::fs::remove_file(&socket).unwrap();
            }
            // Released only after stop has seen it held twice.
            if polls == 2 {
                lock = None;
            }
        })
        .unwrap();
        assert!(stopped);
        assert_eq!(polls, 2);
    }
}
