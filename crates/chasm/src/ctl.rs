//! `chasm ctl` subcommands and output formatting.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use chasm_client::ctl::{self, Response};
use chasm_core::channel::ChannelPaths;
use chasm_run::session_dir;
use clap::Subcommand;

use crate::daemon::{
    ask, crashes, print_outbox, request, restart, start, status, stop, tail, upgrade,
};
use crate::{act, agent, ctl_bridge, launch_agent, layout, peek, search, watch, worktree};

/// How long `chasm ctl watches` waits for the checks it runs.
const WATCHES_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

#[derive(Subcommand)]
pub(crate) enum Ctl {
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
    /// Look at the wake-ups now: wake the agents whose time has come
    Wakeups {
        /// Act as of this time, in ms since the epoch, rather than now
        #[arg(long)]
        now_ms: Option<i64>,
    },
    /// Run the watch checks that are due now, and wait for them to end
    Watches {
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
    /// Follow topics, act and fetch from another program over one process:
    /// commands as JSON lines on stdin, events and answers as JSON lines on
    /// stdout
    ///
    /// Commands, whose `id` the caller chooses:
    ///
    /// {"Subscribe":{"id":1,"topic":{"Index":{}}}}
    /// {"LoadOlder":{"id":1}}   (a timeline's next older page)
    /// {"Unsubscribe":{"id":1}}
    /// {"Fetch":{"id":7,"what":{"SessionInfo":{"session":"…"}}}}
    /// {"Act":{"action_id":"<ULID>","action":{"Archive":{"session":"…"}}}}
    ///
    /// Prints Welcome on every connection and Disconnected when it is lost,
    /// Topic for each message of a subscription, Fetched and Ack as
    /// answers, Error for a line it can't do, and chasmd's own events, such
    /// as AttentionRaised. It connects and subscribes again by itself, and
    /// never starts chasmd.
    ///
    /// The end of stdin ends it at once. An action without an Ack may or
    /// may not have run: send it again with the same action_id, which
    /// chasmd runs only once.
    #[command(verbatim_doc_comment)]
    Bridge,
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
pub(crate) enum Project {
    /// Register the git project containing a path; a directory in no
    /// repository as a folder project (agents and shells, no worktrees),
    /// and the home directory as Home
    Add {
        path: PathBuf,
        /// Set a custom display name for the project
        #[arg(long)]
        name: Option<String>,
    },
    /// Set or reset the display name of a registered project
    Rename {
        /// Any path inside the project (worktree, subdirectory, or folder root)
        path: PathBuf,
        /// The custom display name to show instead of the directory name
        #[arg(conflicts_with = "reset", required_unless_present = "reset")]
        name: Option<String>,
        /// Restore the default directory-derived name
        #[arg(long, conflicts_with = "name")]
        reset: bool,
    },
    /// Set the icon a project has in the sidebar: an image, or the first
    /// letter of its name
    #[command(group = clap::ArgGroup::new("icon").required(true))]
    Icon {
        /// An SVG, PNG, JPEG, WebP or ICO file, best square. chasm keeps a
        /// copy, unless it is a favicon or logo in the project's main
        /// checkout, whose changes it follows
        #[arg(group = "icon")]
        image: Option<PathBuf>,
        /// Show the first letter of the project's name
        #[arg(long, group = "icon")]
        letter: bool,
        /// Show an emoji
        #[arg(long, group = "icon")]
        emoji: Option<String>,
        /// Go back to the image chasm finds in the repository
        #[arg(long, group = "icon")]
        reset: bool,
        /// Any path inside the project; the current directory by default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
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
pub(crate) enum ProfileCmd {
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
pub(crate) enum Session {
    /// Start a session with an agent run, and print its IDs
    New {
        /// The run's working directory
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        /// The agent it runs: claude, agy, pi, codex or opencode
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

pub(crate) fn run(paths: &ChannelPaths, ctl: Ctl) -> Result<ExitCode> {
    match ctl {
        Ctl::Channel => {
            println!("channel={}", paths.channel);
            println!("data_dir={}", paths.data_dir.display());
            println!("runtime_dir={}", paths.runtime_dir.display());
        }
        Ctl::Crashes => crashes(paths)?,
        Ctl::Start => start(paths)?,
        Ctl::Status => match status(paths)? {
            Some(status) => {
                print!("{}", status.to_lines());
                if status.outbox != ctl::OutboxCounts::default() {
                    print_outbox(paths)?;
                }
            }
            None => {
                eprintln!("chasmd is not running on channel {}", paths.channel);
                return Ok(ExitCode::FAILURE);
            }
        },
        Ctl::Stop => stop(paths)?,
        Ctl::Restart => restart(paths)?,
        Ctl::Upgrade { start } => upgrade(paths, start)?,
        Ctl::Prune => match request(paths, ctl::Request::Prune)? {
            Response::Pruned(pruned) => println!("{pruned}"),
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::IdleStop { now_ms } => match request(paths, ctl::Request::IdleStop { now_ms })? {
            Response::IdleStopped(sessions) => sessions.iter().for_each(|s| println!("{s}")),
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::AutoContinue { now_ms } => {
            match request(paths, ctl::Request::AutoContinue { now_ms })? {
                Response::AutoContinued(session) => session.iter().for_each(|s| println!("{s}")),
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Wakeups { now_ms } => match request(paths, ctl::Request::Wakeups { now_ms })? {
            Response::WakeupsRan => {}
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::Watches { now_ms } => match ctl::Session::connect(paths)?
            .request_with_timeout(&ctl::Request::Watches { now_ms }, WATCHES_TIMEOUT)?
        {
            Response::WatchesRan => {}
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::Jobs { fresh, json } => match request(paths, ctl::Request::Jobs { fresh })? {
            Response::Jobs(None) => bail!("chasmd hasn't sampled its jobs yet"),
            Response::Jobs(Some(snapshot)) if json => {
                println!(
                    "{}",
                    chasm_protocol::wire::to_json_string_pretty(snapshot.as_ref())?
                );
            }
            Response::Jobs(Some(snapshot)) => print!("{}", jobs_lines(&snapshot)),
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::LaunchAgent(command) => launch_agent::run(paths, command)?,
        Ctl::Session(Session::New {
            cwd,
            harness,
            ask_approvals,
        }) => {
            let cwd = std::path::absolute(&cwd)?;
            match request(
                paths,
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
                "current" => agent::me()
                    .ok_or_else(|| anyhow::anyhow!("chasm doesn't run this in a session"))?,
                _ => (session.parse())
                    .map_err(|e| anyhow::anyhow!("{session:?} isn't a session id: {e}"))?,
            };
            if !act::session_info(paths, session, json)? {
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
            match self::request(paths, request)? {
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
        } => return tail(paths, &session, follow, from),
        Ctl::Timeline { session } => {
            let mut stdout = io::BufWriter::new(io::stdout().lock());
            let mut conn = None;
            let mut after = None;
            loop {
                let request = ctl::Request::Timeline {
                    session_id: session.clone(),
                    after_seq: after,
                };
                let Response::Timeline(page) = ask(paths, &mut conn, &request)? else {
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
                paths,
                ctl::Request::Live {
                    session_id: session,
                },
            )? {
                Response::Live(live) => {
                    println!(
                        "{}",
                        chasm_protocol::wire::to_json_string_pretty(live.as_ref())?
                    )
                }
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Peek { session } => {
            if !peek::run(paths, &session)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Search { query, limit } => search::run(paths, &query.join(" "), limit)?,
        Ctl::Worktree(command) => {
            if !worktree::run(paths, command)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Resume { session } => {
            match request(
                paths,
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
            paths,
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
                Project::Add { path, name } => ctl::Request::ProjectAdd {
                    path: std::path::absolute(&path)?,
                    name,
                },
                Project::New { target, root, init } => ctl::Request::ProjectNew {
                    target: project_target(&target)?,
                    root: match root {
                        Some(r) => Some(std::path::absolute(expand_home(&r.to_string_lossy())?)?),
                        None => None,
                    },
                    init,
                },
                Project::Rename { .. } | Project::Icon { .. } | Project::Refresh => {
                    unreachable!("matched below")
                }
            };
            match request(paths, asked)? {
                Response::ProjectAdded {
                    project_id,
                    kind,
                    name,
                    renamed,
                    root,
                    worktrees,
                } => {
                    print_project_fields(
                        &project_id,
                        Some(&kind),
                        &name,
                        renamed.as_deref(),
                        &root,
                    );
                    let dir = std::path::Path::new(&root);
                    if !dir.join(chasm_worktree::config::PROJECT_FILE).exists()
                        && chasm_worktree::workmux::project_path(dir).is_some()
                    {
                        crate::config::import_hint();
                    }
                    for worktree in worktrees {
                        println!("worktree={worktree}");
                    }
                }
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Project(Project::Rename { path, name, reset }) => {
            let asked = ctl::Request::ProjectRename {
                path: std::path::absolute(&path)?,
                name: (!reset).then_some(name).flatten(),
            };
            match request(paths, asked)? {
                Response::ProjectRenamed {
                    project_id,
                    name,
                    renamed,
                    root,
                } => {
                    print_project_fields(&project_id, None, &name, renamed.as_deref(), &root);
                }
                other => bail!(crate::unexpected("response", other)),
            }
        }
        Ctl::Project(Project::Icon {
            image,
            letter,
            emoji,
            reset: _,
            project,
        }) => return set_project_icon(paths, image, letter, emoji, &project),
        Ctl::Project(Project::Refresh) => match request(paths, ctl::Request::ProjectRefresh)? {
            Response::Done => {}
            other => bail!(crate::unexpected("response", other)),
        },
        Ctl::Profile(ProfileCmd::List) => match request(paths, ctl::Request::Profiles)? {
            Response::Profiles(report) => print_profiles(&report),
            other => bail!("unexpected response {other:?}"),
        },
        Ctl::Profile(ProfileCmd::Move { path, profile }) => {
            let path = std::path::absolute(&path)?;
            match request(paths, ctl::Request::ProfileMove { path, profile })? {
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
                paths,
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
        Ctl::Watch { topic, scope, tail } => watch::run(paths, &topic, &scope, tail)?,
        Ctl::Bridge => ctl_bridge::run(paths)?,
        Ctl::Act(a) => {
            if !act::run(paths, a)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Fetch { request } => {
            if !act::fetch(paths, chasm_protocol::wire::from_json_str(&request)?)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Ctl::Layout(l) => {
            if !layout::run(paths, l)? {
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

/// `chasm ctl project icon`: gives the project containing `project` `image`,
/// its letter, `emoji` or, with none, the automatic icon.
fn set_project_icon(
    paths: &ChannelPaths,
    image: Option<PathBuf>,
    letter: bool,
    emoji: Option<String>,
    project: &std::path::Path,
) -> Result<ExitCode> {
    use chasm_protocol::{ActResult, Action, ProjectIcon};
    let icon = match image {
        Some(image) => {
            let path = chasm_core::os::canonicalize(&image)
                .with_context(|| format!("cannot find {}", image.display()))?;
            Some(ProjectIcon::Image {
                path: path
                    .into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("the path is not UTF-8"))?,
            })
        }
        None if letter => Some(ProjectIcon::Letter {}),
        None => emoji.map(|emoji| ProjectIcon::Emoji { emoji }),
    };
    let done = match &icon {
        Some(ProjectIcon::Image { .. }) => "the project's icon is that image",
        Some(ProjectIcon::Letter {}) => "the project's icon is its first letter",
        Some(ProjectIcon::Emoji { .. }) => "the project's icon is that emoji",
        None => "the project's icon is automatic",
    };
    let project = crate::act::project_id(paths, project)?;
    let action = Action::SetProjectIcon { project, icon };
    match crate::chasmd::Chasmd::connect(paths)?.act(action)? {
        ActResult::Done { .. } => println!("{done}"),
        ActResult::Rejected { reason, .. } => bail!(crate::fmt::rejection(&reason)),
    }
    Ok(ExitCode::SUCCESS)
}

fn print_project_fields(
    project_id: &str,
    kind: Option<&str>,
    name: &str,
    renamed: Option<&str>,
    root: &str,
) {
    println!("project={project_id}");
    if let Some(kind) = kind {
        println!("kind={kind}");
    }
    println!("name={name}");
    if let Some(renamed) = renamed {
        println!("renamed={renamed}");
    }
    println!("root={root}");
}
