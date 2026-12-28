//! `chasm automation`: saved prompts with a schedule, each run of which is a
//! new chat.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use chasm_core::channel::ChannelPaths;
use chasm_core::clock::now_ms;
use chasm_model::{AgentMode, Harness};
use chasm_protocol::wire::MAX_FRAME_LEN;
use chasm_protocol::{
    Action, AttentionReason, AutomationChange, AutomationDetail, AutomationHold, AutomationId,
    AutomationLate, AutomationLeft, AutomationOutcome, AutomationPause, AutomationPlace,
    AutomationRow, AutomationRunId, AutomationRunRow, Created, FetchBody, FetchError, FetchReq,
    NewAutomation, ProjectId, Repeat as Schedule, ReportKind,
};
use chrono::{DateTime, Local, TimeZone};
use clap::builder::UnknownArgumentValueParser;
use clap::{ArgGroup, Args, Subcommand};
use serde_json::{Value, json};

use super::heartbeat::{millis, parse_cron};
use super::machines::{Found, Listed, Machines};
use super::{Ctx, digest, me, parse_duration, prompt};

#[derive(Args)]
pub struct AutomationCmd {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Save a prompt that chasm runs on a schedule, each time in a new chat,
    /// and print what was saved. It is active at once. To go on in this chat,
    /// or for something once, see `chasm agent heartbeat add`; to hear of
    /// matches of a cheap lookup, `chasm agent watch add`
    #[command(group(ArgGroup::new("when").required(true).args(["cron", "every"])))]
    Add {
        /// What to call it
        name: String,
        /// What each run's agent is told; else --file, else stdin
        prompt: Option<String>,
        #[command(flatten)]
        chosen: Chosen,
    },
    /// List every machine's automations, with their schedule, next run and
    /// latest result. Those of a machine that isn't connected are as last
    /// known
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show an automation with its prompt and latest runs
    Show {
        /// Its name or ID
        automation: String,
        /// How many runs to show
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..))]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
    /// Change an automation; what isn't given stays. A new schedule counts
    /// from now, and a run going on keeps what it started with. With --on it
    /// moves to that machine, into the same project there unless --project
    /// names one: not while a run is going or its changes wait. Its earlier
    /// runs and their chats are deleted
    #[command(alias = "edit", group(ArgGroup::new("when").args(["cron", "every"])))]
    Change {
        /// Its name or ID
        automation: String,
        /// Call it this
        #[arg(long)]
        name: Option<String>,
        /// Tell each run's agent this instead; or give --file
        prompt: Option<String>,
        #[command(flatten)]
        chosen: Chosen,
    },
    /// Start a run now, also while it is paused; does nothing while a run
    /// is going on or its changes wait to be merged
    Run(Which),
    /// Start no more runs by the schedule; one going on isn't stopped
    Pause(Which),
    /// Go on with the schedule of a paused automation, from its next time
    Resume(Which),
    /// Delete an automation with its runs and their chats. A run going on is stopped a few seconds later. Only Undo in
    /// the app, for 8 seconds, brings the runs back: to stop one for now,
    /// `pause` it. A worktree with unmerged changes stays, with its branch
    #[command(alias = "rm")]
    Delete(Which),
    /// For the agent of a run: say in one line what came of it. The last
    /// report counts
    Report {
        /// quiet: you did the job, and nothing needs the user. attention:
        /// you did it, and the user should know what came of it. unable: you
        /// couldn't do it
        #[arg(value_parser = parse_kind)]
        kind: ReportKind,
        /// What you found or did, in one line
        text: String,
    },
}

/// An automation to act on.
#[derive(Args)]
struct Which {
    /// Its name or ID
    automation: String,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct Chosen {
    /// Read the prompt from this file; `-` is stdin
    #[arg(long, conflicts_with = "prompt")]
    file: Option<PathBuf>,
    /// Run at the local times a 5-field cron expression names, such as
    /// "0 9 * * 1-5" (weekdays at 9:00)
    #[arg(long, value_parser = parse_cron)]
    cron: Option<String>,
    /// Run every 30m, 6h or 1d, at least 1m, counted from now
    #[arg(long, value_parser = parse_duration)]
    every: Option<Duration>,
    // An agent that wants a single time is told where that is.
    #[arg(long = "at", id = "at", hide = true, value_parser = only_once())]
    _at: Option<String>,
    #[arg(long = "in", id = "in", hide = true, value_parser = only_once())]
    _in: Option<String>,
    /// The project it works in, by name, folder or ID; `home` is your home
    /// folder. On add, by default the calling chat's, else that of this folder;
    /// on another machine, the one of the same repository or name
    #[arg(long)]
    project: Option<String>,
    /// The machine to run on, by its name in the app. On add, by default this
    /// one
    #[arg(long, value_name = "MACHINE")]
    on: Option<String>,
    /// Give each run a new worktree from the main branch, for jobs that change
    /// code. The next run waits until the changes of the last are merged or
    /// its worktree is removed. With =false, runs work in the main checkout
    #[arg(long, value_name = "BOOL", num_args = 0..=1, require_equals = true,
          default_missing_value = "true")]
    new_worktree: Option<bool>,
    /// The agent: claude, agy, pi, codex or opencode. On add, by default that of the
    /// calling chat, else `agents.default_harness`, else claude
    #[arg(long)]
    harness: Option<Harness>,
    /// The model, one the harness lists. On add, by default that of the calling
    /// chat, if it has this harness, else the harness's own
    #[arg(long)]
    model: Option<String>,
    /// How hard it thinks. On add, by default as for --model
    #[arg(long)]
    effort: Option<String>,
    /// The permission mode: default, acceptEdits, plan, auto or
    /// bypassPermissions, as far as the harness has it. On add, by default that of
    /// new chats
    #[arg(long, value_parser = parse_mode)]
    mode: Option<AgentMode>,
    #[arg(long)]
    json: bool,
}

/// Refuses a flag for a single time, and says what to use.
fn only_once() -> UnknownArgumentValueParser {
    UnknownArgumentValueParser::suggest(
        "an automation repeats, by --cron or --every; for something once, use `chasm agent \
         heartbeat add` with --at or --in",
    )
}

fn parse_kind(text: &str) -> Result<ReportKind, String> {
    ReportKind::parse(text).ok_or_else(|| "say quiet, attention or unable".to_owned())
}

fn parse_mode(text: &str) -> Result<AgentMode, String> {
    AgentMode::parse(text).ok_or_else(|| {
        let all: Vec<_> = AgentMode::ALL.iter().map(|m| m.as_str()).collect();
        format!("use one of {}", all.join(", "))
    })
}

impl Chosen {
    fn place(&self) -> Option<AutomationPlace> {
        self.new_worktree.map(|new| match new {
            true => AutomationPlace::Worktree,
            false => AutomationPlace::Checkout,
        })
    }

    fn repeat(&self) -> Result<Option<Schedule>> {
        Ok(match (&self.cron, self.every) {
            (Some(cron), _) => Some(Schedule::Cron { cron: cron.clone() }),
            (None, Some(every)) => Some(Schedule::Every {
                every_ms: millis(every)?,
            }),
            (None, None) => None,
        })
    }

    /// The prompt given as `text` or a file.
    fn prompt(&mut self, text: Option<String>) -> Result<String> {
        let text = prompt(text, self.file.take().filter(|f| f.as_os_str() != "-"))?;
        // More never reaches chasmd, which refuses one that its harness
        // doesn't take.
        if text.len() >= MAX_FRAME_LEN as usize {
            bail!(
                "the prompt is too long: put the long part in a file that each run can read, and \
                 name it in the prompt"
            );
        }
        Ok(text)
    }
}

/// The project a new automation works in on the machine `on`: `named`, else
/// the calling chat's, else the one holding this folder.
fn project(ctx: &Ctx<'_>, here: &Listed, on: &Listed, named: Option<&str>) -> Result<ProjectId> {
    let caller = me().and_then(|me| ctx.agent(me).ok()).map(|a| a.summary);
    let profile = caller.as_ref().map(|c| c.profile.clone());
    if let Some(named) = named {
        return Ok(on.project_named(named, profile.as_deref())?.id.clone());
    }
    let own = match caller.and_then(|c| c.project) {
        Some(project) => project,
        None => {
            let here = ctx.here().map_err(|e| {
                anyhow!(
                    "{e:#}\nname the project with --project; --project home is your home folder"
                )
            })?;
            here.project
        }
    };
    if on.on.is_none() {
        return Ok(own);
    }
    let Some(own) = here.project(&own) else {
        bail!("name the project{} with --project", on.suffix());
    };
    Ok(on.project_like(own, profile.as_deref())?.id.clone())
}

/// Whether the harness lists `model` with `effort` in `project`. One that
/// lists none, or can't be asked, doesn't.
fn has_model(
    ctx: &mut Ctx<'_>,
    on: &Listed,
    project: &ProjectId,
    harness: Harness,
    (model, effort): (Option<&str>, Option<&str>),
) -> Result<bool> {
    let Some(project) = on.project(project) else {
        return Ok(false);
    };
    let asked = FetchReq::StartModels {
        harness,
        cwd: project.root.clone(),
    };
    Ok(match on.fetch(ctx, asked)? {
        Ok(FetchBody::StartModels { models, default }) => {
            !models.is_empty()
                && (harness.check_listed(&models, model, effort, default.as_deref())).is_ok()
        }
        _ => false,
    })
}

pub fn run(paths: &ChannelPaths, cmd: AutomationCmd) -> Result<()> {
    let mut ctx = Ctx::connect(paths)?;
    let ctx = &mut ctx;
    match cmd.command {
        Command::Add {
            name,
            prompt,
            mut chosen,
        } => {
            let machines = Machines::all(ctx)?;
            let on = match &chosen.on {
                Some(name) => machines.named(name)?,
                None => machines.here(),
            };
            on.connected()?;
            let project = project(ctx, machines.here(), on, chosen.project.as_deref())?;
            let harness = match chosen.harness.or_else(|| ctx.caller()) {
                Some(harness) => harness,
                None => crate::config::default_harness(paths)?.unwrap_or(Harness::Claude),
            };
            let caller = me().and_then(|me| ctx.agent(me).ok()).map(|a| a.summary);
            if let Some(caller) = caller.filter(|c| c.harness == harness && c.model.is_some())
                && chosen.model.is_none()
            {
                let effort = chosen.effort.clone().or(caller.effort);
                let model = (caller.model.as_deref(), effort.as_deref());
                // What another machine lacks is left to its own default.
                if on.on.is_none() || has_model(ctx, on, &project, harness, model)? {
                    chosen.model = caller.model;
                    chosen.effort = effort;
                }
            }
            // An empty one asks for the agent's default.
            chosen.model = chosen.model.filter(|model| !model.is_empty());
            let repeat = chosen.repeat()?.expect("clap wants one");
            let text = chosen.prompt(prompt)?;
            let new = NewAutomation {
                name,
                prompt: text,
                project,
                place: chosen.place().unwrap_or(AutomationPlace::Checkout),
                repeat,
                harness,
                mode: chosen.mode,
                model: chosen.model,
                effort: chosen.effort,
                paused: false,
                // Another machine doesn't have the calling chat.
                made_in: me().filter(|_| on.on.is_none()),
            };
            let automation = Box::new(new.clone());
            let created = on.act(ctx, Action::AddAutomation { automation })?;
            let row = saved(created)?;
            print_saved(&machines, on, "Added", &row, chosen.json);
            for note in alike(ctx, on, &row, &new.prompt) {
                eprintln!("note: {note}");
            }
            Ok(())
        }
        Command::Change {
            automation,
            name,
            prompt: text,
            mut chosen,
        } => {
            let machines = Machines::all(ctx)?;
            let Found { row: old, on: from } = machines.to_act_on(&automation)?;
            let on = match &chosen.on {
                Some(to) => machines.named(to)?,
                None => from,
            };
            let moves = !std::ptr::eq(on, from);
            on.connected()?;
            let profile = old.profile.as_deref();
            let project = match chosen.project.as_deref() {
                Some(named) => Some(on.project_named(named, profile)?.id.clone()),
                None if moves => match from.project(&old.project) {
                    Some(project) => Some(on.project_like(project, profile)?.id.clone()),
                    None => bail!("name the project{} with --project", on.suffix()),
                },
                None => None,
            };
            let text = match (text, &chosen.file) {
                (None, None) => None,
                (text, _) => Some(chosen.prompt(text)?),
            };
            let change = AutomationChange {
                name,
                prompt: text,
                project,
                place: chosen.place(),
                repeat: chosen.repeat()?,
                harness: chosen.harness,
                mode: chosen.mode,
                model: chosen.model,
                effort: chosen.effort,
            };
            if change == AutomationChange::default() {
                if chosen.on.is_some() {
                    if chosen.json {
                        println!("{}", row_json(old, on));
                        return Ok(());
                    }
                    println!("{} is there already", called(old, on));
                    return Ok(());
                }
                bail!("say what to change, such as --cron or --file; see --help");
            }
            if moves {
                let detail = detail(ctx, from, &old.id, 1)?;
                let settings = change.applied(&detail.row, &detail.prompt);
                let row = move_to(ctx, (&detail.row, from), on, settings)?;
                print_saved(&machines, on, "Moved", &row, chosen.json);
                return Ok(());
            }
            let action = Action::ChangeAutomation {
                automation: old.id.clone(),
                base: None,
                change: Box::new(change),
            };
            let created = on.act(ctx, action)?;
            let row = saved(created)?;
            print_saved(&machines, on, "Changed", &row, chosen.json);
            Ok(())
        }
        Command::List { json } => {
            let machines = Machines::all(ctx)?;
            let all = machines.automations();
            if json {
                let all: Vec<_> = all.iter().map(|f| row_json(f.row, f.on)).collect();
                println!("{}", Value::Array(all));
            } else if all.is_empty() {
                println!("no automations; `chasm automation add --help` says how to make one");
            } else {
                let now = now_ms();
                for found in all {
                    println!("{}", line(found, now));
                }
            }
            for note in machines.left_out() {
                eprintln!("note: {note}");
            }
            Ok(())
        }
        Command::Show {
            automation,
            limit,
            json,
        } => {
            let machines = Machines::all(ctx)?;
            let Found { row, on } = machines.get(&automation)?;
            if let Some((other, away)) = on.away() {
                bail!(
                    "{other} {away}, so its prompt and runs can't be read. `chasm automation list` \
                     shows what was last known"
                );
            }
            let detail = detail(ctx, on, &row.id, limit)?;
            if json {
                let mut value = serde_json::to_value(&detail)?;
                value["row"] = row_json(&detail.row, on);
                println!("{value}");
            } else {
                print!("{}", shown(&detail, on, now_ms()));
            }
            Ok(())
        }
        Command::Run(which) => {
            let machines = Machines::all(ctx)?;
            let Found { row, on } = machines.to_act_on(&which.automation)?;
            let (name, show) = (called(row, on), machines.show_command(row));
            let action = Action::RunAutomation {
                automation: row.id.clone(),
            };
            let created = on.act(ctx, action)?;
            match created {
                Some(Created::AutomationRun { run, held }) if which.json => {
                    let mut value = json!({"run": run.0, "started": held.is_none()});
                    if let Some(held) = held {
                        value["held"] = serde_json::to_value(held)?;
                    }
                    println!("{value}");
                }
                Some(Created::AutomationRun {
                    held: Some(held), ..
                }) => match *held {
                    AutomationHold::Going {} => {
                        println!(
                            "{name} is running already, so nothing was started; {show} tells what \
                             comes of it"
                        )
                    }
                    AutomationHold::Changes {
                        worktree,
                        branch,
                        left,
                    } => println!(
                        "nothing was started: the last run of {name} {}. Merge that or remove the \
                         worktree, and the next run can start",
                        left_text(&left, &worktree, branch.as_deref())
                    ),
                },
                Some(Created::AutomationRun { .. }) => {
                    println!("started a run of {name}; {show} tells what comes of it")
                }
                other => bail!("chasmd didn't say what it started: {other:?}"),
            }
            Ok(())
        }
        Command::Pause(which) => {
            let machines = Machines::all(ctx)?;
            let Found { row, on } = machines.to_act_on(&which.automation)?;
            let row = &pause(ctx, on, row, true)?;
            if which.json {
                println!("{}", row_json(row, on));
                return Ok(());
            }
            let going = match is_going(row) {
                true => "; the run going on isn't stopped",
                false => "",
            };
            println!("paused {}{going}", called(row, on));
            Ok(())
        }
        Command::Resume(which) => {
            let machines = Machines::all(ctx)?;
            let Found { row, on } = machines.to_act_on(&which.automation)?;
            let row = pause(ctx, on, row, false)?;
            if which.json {
                println!("{}", row_json(&row, on));
                return Ok(());
            }
            println!(
                "resumed {}; next run: {}",
                called(&row, on),
                next(&row, on, now_ms())
            );
            Ok(())
        }
        Command::Delete(which) => {
            let machines = Machines::all(ctx)?;
            let Found { row, on } = machines.to_act_on(&which.automation)?;
            // While it can still be read. A delete doesn't wait on it.
            let kept = (detail(ctx, on, &row.id, u32::MAX).ok()).map_or_else(Vec::new, kept);
            let action = Action::DeleteAutomation {
                automation: row.id.clone(),
            };
            on.act(ctx, action)?;
            if which.json {
                println!("{}", json!({"deleted": row.id.0}));
                return Ok(());
            }
            let going = match is_going(row) {
                true => "; the run going on is stopped in a few seconds",
                false => "",
            };
            println!(
                "deleted {} with its runs and their chats{going}",
                called(row, on)
            );
            for line in kept {
                println!("{line}");
            }
            println!(
                "Undo shows in the app for 8 seconds; after that its runs don't come back. To \
                 stop an automation for now, `pause` is better than deleting it."
            );
            Ok(())
        }
        Command::Report { kind, text } => {
            let Some(session) = me() else {
                bail!("only the agent of an automation's run reports, from its own shell");
            };
            ctx.act(Action::ReportAutomation {
                session,
                kind,
                text,
            })?;
            println!("reported {}; the last report counts", kind.as_str());
            Ok(())
        }
    }
}

fn pause(
    ctx: &mut Ctx<'_>,
    on: &Listed,
    row: &AutomationRow,
    paused: bool,
) -> Result<Box<AutomationRow>> {
    let action = Action::PauseAutomation {
        automation: row.id.clone(),
        paused,
    };
    saved(on.act(ctx, action)?)
}

/// Moves `row` from the machine `from` to `to` with `settings`: pauses it,
/// adds it there and only then deletes it, so that it never runs on both and
/// is never lost.
fn move_to(
    ctx: &mut Ctx<'_>,
    (row, from): (&AutomationRow, &Listed),
    to: &Listed,
    settings: NewAutomation,
) -> Result<Box<AutomationRow>> {
    let on = to.on.as_ref().map_or("this machine", |on| &on.name);
    let broke_off = |e: anyhow::Error| {
        anyhow!(
            "{} is paused, and may be on {on} too: {e:#}",
            called(row, from)
        )
    };
    let resumes = !settings.paused;
    let added = match pause(ctx, from, row, true)?.stays_while() {
        Some(why) => Err(why.to_owned()),
        None => {
            let automation = Box::new(settings);
            to.answer(ctx, Action::AddAutomation { automation })
                .map_err(broke_off)?
        }
    };
    let created = match added {
        Ok(created) => created,
        // Nothing is there, so it goes on where it is.
        Err(why) => {
            if resumes {
                pause(ctx, from, row, false)?;
            }
            bail!("not moved: {why}");
        }
    };
    let automation = row.id.clone();
    let there = saved(created).map_err(broke_off)?;
    from.act(ctx, Action::DeleteAutomation { automation })
        .map_err(broke_off)?;
    Ok(there)
}

fn is_going(row: &AutomationRow) -> bool {
    row.latest.as_ref().is_some_and(|run| run.outcome.is_none())
}

/// Its name, with its machine's unless it is this one.
fn called(row: &AutomationRow, on: &Listed) -> String {
    format!("{}{}", row.name, on.suffix())
}

/// Automation `id` with its latest `limit` runs, which chasmd gives a page
/// at a time.
fn detail(
    ctx: &mut Ctx<'_>,
    on: &Listed,
    id: &AutomationId,
    limit: u32,
) -> Result<AutomationDetail> {
    let mut detail = page(ctx, on, id, None, limit)?;
    while detail.more && detail.runs.len() < limit as usize {
        let before = detail.runs.last().map(|run| run.id.clone());
        let next = page(ctx, on, id, before, limit - detail.runs.len() as u32)?;
        detail.runs.extend(next.runs);
        detail.more = next.more;
    }
    Ok(detail)
}

fn page(
    ctx: &mut Ctx<'_>,
    on: &Listed,
    id: &AutomationId,
    before: Option<AutomationRunId>,
    limit: u32,
) -> Result<AutomationDetail> {
    let asked = FetchReq::Automation {
        automation: id.clone(),
        before,
        limit,
    };
    match on.fetch(ctx, asked)? {
        Ok(FetchBody::Automation { automation }) => Ok(*automation),
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(FetchError::NotFound {}) => bail!("the automation was deleted meanwhile"),
        Err(e) => bail!("cannot read the automation: {e:?}"),
    }
}

fn saved(created: Option<Created>) -> Result<Box<AutomationRow>> {
    match created {
        Some(Created::Automation { automation }) => Ok(automation),
        _ => bail!("chasmd didn't say what it saved"),
    }
}

fn print_saved(machines: &Machines, on: &Listed, did: &str, row: &AutomationRow, json: bool) {
    if json {
        return println!("{}", row_json(row, on));
    }
    print!("{did} {}\n{}", row.name, fields(row, on, now_ms()));
    println!("{} prints its prompt.", machines.show_command(row));
}

/// Says which other automations of the project of `new`, just added, have its
/// name or its prompt, `prompt`. Any that can't be read is left out.
fn alike(ctx: &mut Ctx<'_>, on: &Listed, new: &AutomationRow, prompt: &str) -> Vec<String> {
    let others = (on.automations.iter()).filter(|a| a.id != new.id && a.project == new.project);
    others
        .filter_map(|other| {
            let name = other.name.eq_ignore_ascii_case(&new.name);
            let same = (detail(ctx, on, &other.id, 1))
                .is_ok_and(|detail| detail.prompt.trim() == prompt.trim());
            let what = match (name, same) {
                (true, true) => "name and prompt",
                (true, false) => "name",
                (false, true) => "prompt",
                (false, false) => return None,
            };
            let both = match other.paused {
                Some(_) => "It is paused",
                None => "Both run now",
            };
            Some(format!(
                "this project already had an automation with the same {what}: {} ({}), {}. {both}; \
                 if one is enough, delete the other by its ID",
                other.name,
                other.id.0,
                other.repeat.text()
            ))
        })
        .collect()
}

/// A line for each worktree of the runs of `detail` that a delete leaves.
fn kept(detail: AutomationDetail) -> Vec<String> {
    (detail.runs.iter())
        .filter(|run| {
            let back = run.back && run.left.is_some() && !run.merged;
            !run.gone && (run.waits || back || run.outcome.is_none())
        })
        .filter_map(|run| {
            let (worktree, branch) = (run.worktree.as_deref()?, run.branch.as_deref()?);
            Some(match run.outcome {
                None => format!(
                    "If the run going on has changed anything, its worktree stays: branch \
                     {branch} ({worktree})"
                ),
                Some(_) => format!(
                    "A worktree stays, as its changes aren't merged: branch {branch} ({worktree})"
                ),
            })
        })
        .collect()
}

/// How many runs wait for the user, to answer or to merge, those of
/// `project` alone if one is named. Machines that can't be asked count none.
pub(super) fn waiting(ctx: &mut Ctx<'_>, project: Option<&str>) -> usize {
    let Ok(machines) = Machines::all(ctx) else {
        return 0;
    };
    (machines.automations().into_iter())
        .filter(|Found { row, on }| {
            on.away().is_none()
                && project
                    .is_none_or(|name| (on.project(&row.project)).is_some_and(|p| p.name == name))
        })
        .map(|Found { row, on }| {
            let asking = (row.latest.iter()).filter(|run| !run.waits && asks(run, on).is_some());
            row.waiting_runs().count() + asking.count()
        })
        .sum()
}

/// The row as `--json` prints it: with its schedule in words and its machine,
/// which has no name if it is this one.
fn row_json(row: &AutomationRow, on: &Listed) -> Value {
    let mut value = serde_json::to_value(row).expect("a row encodes");
    value["schedule"] = json!(row.repeat.text());
    let other = on.on.as_ref();
    value["machine"] = json!({
        "name": other.map(|on| &on.name),
        "connected": other.is_none_or(|on| on.away.is_none()),
        "known_ms": other.and_then(|on| on.known_ms),
    });
    if let Some(asks) = row.latest.as_ref().and_then(|run| asks(run, on)) {
        value["asks"] = json!(asks);
    }
    value
}

fn local(ms: i64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt(ms)
        .earliest()
        .unwrap_or_default()
}

/// `ms` with its date, and the year when it isn't this one.
fn date(ms: i64, now: i64) -> String {
    use chrono::Datelike as _;
    let at = local(ms);
    let format = match at.year() == local(now).year() {
        true => "%a %-d %b %H:%M",
        false => "%a %-d %b %Y %H:%M",
    };
    at.format(format).to_string()
}

fn next(row: &AutomationRow, on: &Listed, now: i64) -> String {
    match (&row.paused, row.next_ms) {
        (Some(AutomationPause::User {}), _) => "none, it is paused".into(),
        (Some(AutomationPause::FolderGone { path }), _) => {
            format!("none, it is paused because the project's folder {path} is gone")
        }
        _ if row.waiting_runs().next().is_some() => match row.waiting_runs().count() {
            1 => "none until a run's changes are merged or removed".into(),
            n => format!("none until the changes of {n} runs are merged or removed"),
        },
        _ if row
            .latest
            .as_ref()
            .is_some_and(|run| asks(run, on).is_some()) =>
        {
            "none until the run that waits for the user ends".into()
        }
        _ if (row.latest.as_ref())
            .is_some_and(|run| run.outcome.is_none() && run.overrun_ms.is_some()) =>
        {
            "none until the run still going ends".into()
        }
        (None, Some(at)) => match on.away() {
            Some((other, _)) if at <= now => format!(
                "it was due {}, and whether it ran is unknown until {other} is connected",
                date(at, now)
            ),
            _ => date(at, now),
        },
        (None, None) => "none, the schedule has no time left".into(),
    }
}

/// What `run`, which is going, waits for the user for, if it does.
fn asks<'a>(run: &AutomationRunRow, on: &'a Listed) -> Option<&'a AttentionReason> {
    let session = run.session.filter(|_| run.outcome.is_none())?;
    on.asking.get(&session)
}

/// How a run ended, and what its agent reported.
fn result(run: &AutomationRunRow, on: &Listed, now: i64) -> (String, String) {
    match &run.outcome {
        None if run.session.is_none() => ("starting".into(), String::new()),
        None => {
            let limit = run.session.and_then(|s| on.limited.get(&s));
            let how = match asks(run, on) {
                None if limit.is_some() => {
                    return (
                        format!("waits out a {}", digest::usage_limit(limit.copied(), now)),
                        String::new(),
                    );
                }
                None => "going on",
                Some(AttentionReason::Approval { .. }) => "waits for an approval",
                Some(AttentionReason::Question {}) => "asked a question",
                Some(_) => "waits for the user",
            };
            (how.into(), String::new())
        }
        Some(AutomationOutcome::Stopped {}) => ("stopped by the user".into(), String::new()),
        Some(AutomationOutcome::Failed { message, .. }) => (
            "failed".into(),
            chasm_model::error_label(message).unwrap_or_else(|| message.clone()),
        ),
        Some(AutomationOutcome::Reported { kind, text }) => (
            match kind {
                ReportKind::Quiet => "quiet",
                ReportKind::Attention => "attention",
                ReportKind::Unable => "couldn't check",
            }
            .into(),
            text.clone(),
        ),
    }
}

/// What a run left in `worktree`, as what follows its name.
fn left_text(left: &AutomationLeft, worktree: &str, branch: Option<&str>) -> String {
    let at = match branch {
        Some(branch) => format!("{worktree} (branch {branch})"),
        None => worktree.to_owned(),
    };
    let count = |n: u32, what: &str| match n {
        0 => None,
        1 => Some(format!("1 {what}")),
        n => Some(format!("{n} {what}s")),
    };
    match left {
        AutomationLeft::Changes { files, commits } => {
            let parts = [count(*files, "changed file"), count(*commits, "commit")];
            let parts: Vec<_> = parts.into_iter().flatten().collect();
            format!("left {} in {at}", parts.join(" and "))
        }
        AutomationLeft::Unknown { reason } => {
            format!("may have left changes in {at}, which chasm couldn't look at: {reason}")
        }
    }
}

/// What `run` left, and whether that holds up the next one or what became of
/// it.
fn left_note(run: &AutomationRunRow) -> Option<String> {
    let (left, worktree) = (run.left.as_ref()?, run.worktree.as_deref()?);
    let text = left_text(left, worktree, run.branch.as_deref());
    let since = match run {
        AutomationRunRow { waits: true, .. } => {
            "it waits for you to merge, and no other run starts until that is merged or removed"
        }
        AutomationRunRow { merged: true, .. } => "merged since",
        AutomationRunRow { gone: true, .. } => "removed since",
        AutomationRunRow { back: true, .. } => "removed and brought back since",
        _ => "no changes are left there",
    };
    Some(format!("{text}; {since}"))
}

fn result_text(run: &AutomationRunRow, on: &Listed, now: i64) -> String {
    match result(run, on, now) {
        (how, text) if text.is_empty() => how,
        (how, text) => format!("{how}: {text}"),
    }
}

fn times(n: u32) -> String {
    match n {
        1 => "once".to_owned(),
        n => format!("{n} times"),
    }
}

/// When `row` runs, and in whose time, unless its clock is as this one's.
fn schedule(row: &AutomationRow, on: &Listed, now: i64) -> String {
    let text = row.repeat.text();
    match &on.on {
        Some(on) if !row.runs_in_local_time(now) => format!("{text}, {}'s local time", on.name),
        _ => text,
    }
}

/// What was saved of `row`, a line each.
fn fields(row: &AutomationRow, on: &Listed, now: i64) -> String {
    let project = match on.project(&row.project) {
        Some(p) => format!("{} ({})", p.display_name(), p.root),
        None => row.project.0.clone(),
    };
    let machine = match (&on.on, chasm_core::remote::hostname()) {
        (Some(on), _) => on.name.clone(),
        (None, Some(name)) => format!("this one ({name})"),
        (None, None) => "this one".to_owned(),
    };
    let own = || "the agent's default".to_owned();
    let mut out = String::new();
    let mut field = |name: &str, value: &str| {
        out += &format!("  {:<14}{value}\n", format!("{name}:"));
    };
    field("ID", &row.id.0);
    field("Schedule", &schedule(row, on, now));
    field("Next run", &next(row, on, now));
    field("Machine", &machine);
    field("Project", &project);
    field(
        "Working copy",
        match (row.place, on.project(&row.project).map(|p| p.kind)) {
            (AutomationPlace::Worktree, _) => "a new worktree for each run",
            (_, Some(kind)) if kind.is_folder() => "the folder itself",
            _ => "the main checkout",
        },
    );
    field("Agent", row.harness.as_str());
    field("Model", &row.model.clone().unwrap_or_else(own));
    field("Effort", &row.effort.clone().unwrap_or_else(own));
    field(
        "Mode",
        match row.harness.modes().is_empty() {
            true => "never asks",
            false => row.mode.as_str(),
        },
    );
    if let Some(failing) = &row.failing {
        let since = date(failing.since_ms, now);
        field(
            "Failing",
            &format!("{} since {since}", times(failing.times)),
        );
    }
    out
}

fn line(Found { row, on }: Found<'_>, now: i64) -> String {
    let mut out = format!(
        "{}  {}  {} · {} · next run: {}",
        row.id.0,
        row.name,
        on.place(&row.project),
        schedule(row, on, now),
        next(row, on, now)
    );
    if let Some((other, away)) = on.away() {
        out += &format!("\n    {other} {away}; this is as last known");
        if let Some(known) = on.on.as_ref().and_then(|on| on.known_ms) {
            out += &format!(", {}", date(known, now));
        }
    }
    if let Some(run) = &row.latest {
        out += &format!(
            "\n    latest, {}: {}",
            date(run.begun_ms, now),
            result_text(run, on, now)
        );
        if let Some(left) = left_note(run) {
            out += &format!("\n    it {left}");
        }
    }
    if let Some(failing) = &row.failing {
        out += &format!(
            "\n    failed {} since {}",
            times(failing.times),
            date(failing.since_ms, now)
        );
    }
    for run in &row.waiting {
        out += &format!(
            "\n    still waits, {}: {}",
            date(run.begun_ms, now),
            result_text(run, on, now)
        );
        if let Some(left) = left_note(run) {
            out += &format!("\n    it {left}");
        }
    }
    if let Some(run) = &row.finding {
        out += &format!(
            "\n    not opened yet, {}: {}",
            date(run.begun_ms, now),
            result_text(run, on, now)
        );
    }
    out
}

fn shown(detail: &AutomationDetail, on: &Listed, now: i64) -> String {
    let AutomationDetail {
        row,
        prompt,
        runs,
        more,
    } = detail;
    let mut out = format!("{}\n{}\nPrompt:\n\n", row.name, fields(row, on, now));
    for text in prompt.trim_end().lines() {
        out += &match text {
            "" => "\n".to_owned(),
            text => format!("  {text}\n"),
        };
    }
    if runs.is_empty() {
        return out + "\nNo runs yet.\n";
    }
    out += "\nRuns, newest first:\n\n";
    for run in runs {
        out += &format!(
            "  {}  {}\n",
            date(run.begun_ms, now),
            result_text(run, on, now)
        );
        let mut notes = Vec::new();
        match run.due_ms {
            None => notes.push("asked for".to_owned()),
            Some(due) => {
                if let Some(late) = run.late {
                    notes.push(format!(
                        "due {}, late because {}",
                        date(due, now),
                        match late {
                            AutomationLate::Asleep => "the machine was asleep",
                            AutomationLate::Down => "chasm wasn't running",
                        }
                    ));
                }
            }
        }
        if run.skipped > 0 {
            let skipped = match run.skipped {
                1 => "1 run".to_owned(),
                n => format!("{n} runs"),
            };
            notes.push(match run.overrun_ms {
                Some(_) => format!("still running at the next due time; {skipped} skipped"),
                None => format!("{skipped} skipped because of what it left"),
            });
        }
        notes.extend(left_note(run));
        match run.session {
            Some(_) if run.chat_deleted => notes.push("its chat was deleted".into()),
            Some(session) => notes.push(match &on.on {
                None => format!("chasm agent read {session}"),
                Some(on) => format!("its chat is on {}", on.name),
            }),
            None => {}
        }
        if !notes.is_empty() {
            out += &format!("    {}\n", notes.join(" · "));
        }
    }
    if *more {
        out += "  older runs: --limit\n";
    }
    out
}
