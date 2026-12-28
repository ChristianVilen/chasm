//! `chasm agent heartbeat`: have chasm wake an agent later, once, on an
//! interval or at clock times, instead of the agent sleeping inside its
//! turn.

use anyhow::{Result, anyhow, bail};
use chasm_model::SessionId;
use chasm_protocol::{
    Action, Created, FetchBody, FetchError, FetchReq, Heartbeat, HeartbeatCadence, HeartbeatEnd,
};
use chrono::{DateTime, Local, NaiveDateTime, NaiveTime, TimeZone};
use clap::{ArgGroup, Subcommand};
use std::path::PathBuf;
use std::time::Duration;

use super::{Ctx, me, parse_duration, prompt};
use chasm_core::clock::now_ms;

#[derive(Subcommand)]
pub enum HeartbeatCmd {
    /// Wake an agent with a prompt, once (--in, --at), every so often
    /// (--every) or at clock times (--cron). Run inside an agent, it wakes
    /// that agent. The prompt is sent once the agent is idle and nothing
    /// you typed waits ahead of it. For a standing job that starts a new
    /// agent each time, see `chasm automation add`
    #[command(group(ArgGroup::new("when").required(true).args(["every", "cron", "inside", "at"])))]
    Add {
        /// What to tell the agent when it wakes; else --file, else stdin
        prompt: Option<String>,
        /// Read the prompt from this file
        #[arg(long, conflicts_with = "prompt")]
        file: Option<PathBuf>,
        /// Wake it every 10m, 2h or 1d, at least 1m, from now
        #[arg(long, value_parser = parse_duration)]
        every: Option<Duration>,
        /// Wake it at the local times a 5-field cron expression names, such
        /// as "0 9 * * 1-5" (weekdays at 9:00)
        #[arg(long, value_parser = parse_cron)]
        cron: Option<String>,
        /// Wake it once, in 20m or 1h
        #[arg(long = "in", id = "inside", value_parser = parse_duration)]
        inside: Option<Duration>,
        /// Wake it once at 23:00 (the next one), 2026-12-08 07:30, or an
        /// RFC 3339 time
        #[arg(long)]
        at: Option<String>,
        /// End it this long after adding it, such as 3h
        #[arg(long, value_parser = parse_duration, conflicts_with_all = ["inside", "at"])]
        expires_in: Option<Duration>,
        /// End it after waking the agent this many times
        #[arg(long, conflicts_with_all = ["inside", "at"])]
        max_runs: Option<u32>,
        /// A name to remove it by
        #[arg(long)]
        name: Option<String>,
        /// Wake this agent rather than yourself
        #[arg(long)]
        agent: Option<String>,
    },
    /// List an agent's heartbeats and wake-ups
    List {
        /// Default yourself
        #[arg(long)]
        agent: Option<String>,
        /// Ended ones too
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// End a heartbeat or cancel a wake-up, by ID or name; a wake already
    /// sent isn't undone
    Rm {
        heartbeat: String,
        #[arg(long)]
        agent: Option<String>,
    },
}

/// The agent a command is about: `--agent`, else the caller's own.
fn target(ctx: &Ctx<'_>, agent: Option<&str>) -> Result<SessionId> {
    match agent {
        Some(agent) => Ok(ctx.resolve(agent)?.id()),
        None => me().ok_or_else(|| anyhow!("run it inside an agent, or name one with --agent")),
    }
}

pub fn run(ctx: &mut Ctx<'_>, cmd: HeartbeatCmd) -> Result<()> {
    match cmd {
        HeartbeatCmd::Add {
            prompt: text,
            file,
            every,
            cron,
            inside,
            at,
            expires_in,
            max_runs,
            name,
            agent,
        } => {
            let session = target(ctx, agent.as_deref())?;
            let text = prompt(text, file)?;
            let now = now_ms();
            let cadence = match (every, cron, inside, at) {
                (Some(every), ..) => HeartbeatCadence::Every {
                    every_ms: millis(every)?,
                },
                (None, Some(cron), ..) => HeartbeatCadence::Cron { cron },
                (None, None, Some(inside), _) => HeartbeatCadence::At {
                    at_ms: now.saturating_add(i64::try_from(millis(inside)?)?),
                },
                (None, None, None, Some(at)) => {
                    let now = Local.timestamp_millis_opt(now).single();
                    HeartbeatCadence::At {
                        at_ms: parse_at(&at, now.unwrap_or_else(Local::now))?,
                    }
                }
                (None, None, None, None) => bail!("say when: --every, --cron, --in or --at"),
            };
            let created = ctx.act(Action::AddHeartbeat {
                session,
                prompt: text,
                name,
                cadence: cadence.clone(),
                expires_in_ms: expires_in.map(millis).transpose()?,
                max_runs,
                from: me(),
            })?;
            let Some(Created::Heartbeat { id }) = created else {
                bail!("chasmd didn't say what it made");
            };
            match (cadence.repeat(), cadence) {
                (Some(repeat), _) => {
                    // chasmd's own first slot: it keeps the clock, in its
                    // time zone. The heartbeat exists whether or not that
                    // can be read back.
                    let first = heartbeats(ctx, session)
                        .ok()
                        .into_iter()
                        .flatten()
                        .find(|b| b.id == id)
                        .and_then(|b| b.next_ms);
                    match first {
                        Some(at) => println!(
                            "heartbeat {id}: {}, first at {}",
                            repeat.text(),
                            clock(at, now)
                        ),
                        None => println!("heartbeat {id}: {}", repeat.text()),
                    }
                }
                (None, HeartbeatCadence::At { at_ms }) => {
                    println!("wake-up {id}: at {}", clock(at_ms, now));
                }
                (None, _) => {}
            }
        }
        HeartbeatCmd::List { agent, all, json } => {
            let session = target(ctx, agent.as_deref())?;
            let mut beats = heartbeats(ctx, session)?;
            if !all {
                beats.retain(|b| b.ended.is_none());
            }
            if json {
                println!("{}", serde_json::to_string(&beats)?);
            } else if beats.is_empty() {
                println!("no heartbeats");
            }
            if !json {
                let now = now_ms();
                for beat in &beats {
                    println!("{}", line(beat, now));
                }
            }
        }
        HeartbeatCmd::Rm { heartbeat, agent } => {
            let session = target(ctx, agent.as_deref())?;
            // The daemon ends a heartbeat by its ID alone; a name is
            // resolved here, to the live one that has it now.
            let beats = heartbeats(ctx, session)?;
            let id = resolve(&beats, &heartbeat)
                .ok_or_else(|| anyhow!("no live heartbeat {heartbeat}"))?
                .to_owned();
            ctx.act(Action::RemoveHeartbeat {
                session,
                heartbeat: id,
            })
            .map_err(|e| match e.to_string().starts_with("not found") {
                true => anyhow!("no live heartbeat {heartbeat}"),
                false => e,
            })?;
            println!("removed {heartbeat}");
        }
    }
    Ok(())
}

/// The ID of the live heartbeat `which` names, by ID or name.
fn resolve<'a>(beats: &'a [Heartbeat], which: &str) -> Option<&'a str> {
    // An ID that names a heartbeat settles it, ended or not: it never falls
    // through to a live heartbeat that came to carry it as a name.
    if let Some(by_id) = beats.iter().find(|b| b.id == which) {
        return by_id.ended.is_none().then_some(by_id.id.as_str());
    }
    beats
        .iter()
        .find(|b| b.ended.is_none() && b.name.as_deref() == Some(which))
        .map(|b| b.id.as_str())
}

fn heartbeats(ctx: &mut Ctx<'_>, session: SessionId) -> Result<Vec<Heartbeat>> {
    match ctx.chasmd.fetch(FetchReq::Heartbeats { session })? {
        Ok(FetchBody::Heartbeats { heartbeats }) => Ok(heartbeats),
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(FetchError::NotFound {}) => bail!("no session {session}"),
        Err(e) => bail!("cannot list heartbeats: {e:?}"),
    }
}

/// A cron expression `--cron` takes: 5 fields in local time.
pub(super) fn parse_cron(text: &str) -> Result<String, String> {
    chasm_protocol::parse_cron(text).map(|_| text.trim().to_owned())
}

pub(super) fn millis(d: Duration) -> Result<u64> {
    u64::try_from(d.as_millis()).map_err(|_| anyhow!("that is too long"))
}

/// `ms` as the local `HH:MM`, with the date when it isn't today.
pub(super) fn clock(ms: i64, now: i64) -> String {
    let at = |ms| Local.timestamp_millis_opt(ms).single();
    match (at(ms), at(now)) {
        (Some(t), Some(n)) if t.date_naive() == n.date_naive() => t.format("%H:%M").to_string(),
        (Some(t), _) => t.format("%Y-%m-%d %H:%M").to_string(),
        _ => ms.to_string(),
    }
}

fn line(beat: &Heartbeat, now: i64) -> String {
    let when = match (&beat.cadence, beat.cadence.repeat()) {
        (_, Some(repeat)) => repeat.text(),
        (HeartbeatCadence::At { at_ms }, None) => format!("once at {}", clock(*at_ms, now)),
        (_, None) => String::new(),
    };
    let mut out = format!(
        "{}  {}  {when}",
        beat.id,
        beat.name.as_deref().unwrap_or("-")
    );
    match beat.ended {
        Some((why, at)) => {
            let why = match why {
                HeartbeatEnd::Fired {} => "fired",
                HeartbeatEnd::Removed {} => "removed",
                HeartbeatEnd::Expired {} => "expired",
                HeartbeatEnd::MaxRuns {} => "max runs",
                HeartbeatEnd::Archived {} => "agent archived",
                HeartbeatEnd::FolderGone {} => "folder gone",
            };
            out += &format!("  ended: {why} at {}", clock(at, now));
        }
        None => {
            if beat.pending_ms.is_some() {
                out += "  due, waiting for the agent";
            } else if let Some(next) = beat.next_ms {
                out += &format!("  next {}", clock(next, now));
            }
            if !beat.cadence.once() {
                out += &match beat.max_runs {
                    Some(max) => format!("  woke {}/{max}", beat.runs),
                    None => format!("  woke {}", beat.runs),
                };
            }
            if let Some(at) = beat.expires_ms {
                out += &format!("  until {}", clock(at, now));
            }
        }
    }
    let text = beat.prompt.lines().next().unwrap_or("");
    let cut: String = text.chars().take(60).collect();
    out + &format!("  {cut}{}", if cut == text { "" } else { "…" })
}

/// A local time given as `HH:MM` (the next one), `YYYY-MM-DD HH:MM` or RFC
/// 3339, in Unix milliseconds.
fn parse_at(text: &str, now: DateTime<Local>) -> Result<i64> {
    parse_with(text, now, |wall| Local.from_local_datetime(&wall))
}

fn parse_with<T: TimeZone>(
    text: &str,
    now: DateTime<T>,
    resolve: impl Fn(NaiveDateTime) -> chrono::LocalResult<DateTime<T>>,
) -> Result<i64>
where
    T::Offset: Copy,
{
    let text = text.trim();
    if let Ok(time) = NaiveTime::parse_from_str(text, "%H:%M") {
        let today = now.date_naive();
        for date in [today, today.succ_opt().unwrap_or(today)] {
            let wall = date.and_time(time);
            match local_after(resolve(wall), now) {
                Some(at) if at > now => return Ok(at.timestamp_millis()),
                Some(_) => {}
                // Clocks skip it that day: a time still ahead on the wall
                // clock can't be meant for a later one.
                None if wall > now.naive_local() => {
                    bail!("{text} doesn't exist on {date}: the clocks skip it")
                }
                None => {}
            }
        }
        bail!("{text} doesn't exist today or tomorrow in this time zone");
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M") {
        return local_after(resolve(dt), now)
            .map(|at| at.timestamp_millis())
            .ok_or_else(|| anyhow!("{text} doesn't exist in this time zone: the clocks skip it"));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Ok(dt.timestamp_millis());
    }
    bail!("{text:?} is not a time: use 23:00, \"2026-12-08 07:30\" or an RFC 3339 time")
}

/// The moment a local time happens: none if the clocks skip it, and of
/// the two moments of a repeated hour the first one that is still ahead of
/// `now`, else the last.
fn local_after<T: Ord + Copy>(times: chrono::LocalResult<T>, now: T) -> Option<T> {
    match times {
        chrono::LocalResult::Single(at) => Some(at),
        chrono::LocalResult::Ambiguous(a, b) => {
            let (first, last) = (a.min(b), a.max(b));
            Some(if first > now { first } else { last })
        }
        chrono::LocalResult::None => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_name_resolves_to_the_live_heartbeat_that_has_it() {
        use super::*;
        let beat = |id: &str, name: Option<&str>, ended: bool| Heartbeat {
            id: id.into(),
            name: name.map(str::to_owned),
            prompt: "p".into(),
            cadence: HeartbeatCadence::Every { every_ms: 60_000 },
            created_ms: 0,
            next_ms: None,
            pending_ms: None,
            runs: 0,
            max_runs: None,
            expires_ms: None,
            last_coalesced_ms: None,
            ended: ended.then_some((chasm_protocol::HeartbeatEnd::Removed {}, 1)),
            wake: None,
        };
        let beats = [
            beat("aaaaaa", Some("ci"), true),
            beat("bbbbbb", Some("ci"), false),
            beat("cccccc", None, false),
        ];
        // The ended one that had the name isn't the one it names now.
        assert_eq!(resolve(&beats, "ci"), Some("bbbbbb"));
        assert_eq!(resolve(&beats, "cccccc"), Some("cccccc"));
        // The ended one's ID doesn't reach the live one named like it.
        let mut beats = beats.to_vec();
        beats[1].name = Some("aaaaaa".into());
        assert_eq!(resolve(&beats, "aaaaaa"), None);
        assert_eq!(resolve(&beats, "ci"), None);
        assert_eq!(resolve(&beats[1..], "aaaaaa"), Some("bbbbbb"));
        assert_eq!(resolve(&beats, "nope"), None);
    }

    use super::*;

    #[test]
    fn cron_takes_five_fields_and_the_limits_of_a_repeat() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(subcommand)]
            cmd: HeartbeatCmd,
        }
        let parse = |args: &[&str]| {
            Cli::try_parse_from([&["chasm", "add", "check"], args].concat()).map(|c| c.cmd)
        };
        let Ok(HeartbeatCmd::Add { cron, max_runs, .. }) =
            parse(&["--cron", "0 9 * * 1-5", "--max-runs", "3"])
        else {
            panic!("--cron parses");
        };
        assert_eq!((cron.as_deref(), max_runs), (Some("0 9 * * 1-5"), Some(3)));
        for bad in [
            &["--cron", "0 0 9 * * 1-5"][..],
            &["--cron", "0 9 30 2 *"],
            &["--cron", "0 9 * * *", "--every", "10m"],
            &["--at", "9:00", "--max-runs", "3"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    fn at(s: &str) -> DateTime<Local> {
        Local
            .from_local_datetime(&NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap())
            .earliest()
            .unwrap()
    }

    #[test]
    fn a_bare_time_is_the_next_one() {
        let now = at("2026-12-08 22:30");
        assert_eq!(
            parse_at("23:00", now).unwrap(),
            at("2026-12-08 23:00").timestamp_millis()
        );
        assert_eq!(
            parse_at("22:00", now).unwrap(),
            at("2026-12-09 22:00").timestamp_millis()
        );
        assert_eq!(
            parse_at("2026-12-10 07:30", now).unwrap(),
            at("2026-12-10 07:30").timestamp_millis()
        );
        assert!(parse_at("soon", now).is_err());
    }

    // Model the two New York transitions without relying on process-wide TZ.
    fn new_york(wall: NaiveDateTime) -> chrono::LocalResult<DateTime<chrono::FixedOffset>> {
        use chrono::{Datelike, FixedOffset, LocalResult, Timelike};
        let standard = FixedOffset::west_opt(5 * 3600)
            .unwrap()
            .from_local_datetime(&wall);
        let daylight = FixedOffset::west_opt(4 * 3600)
            .unwrap()
            .from_local_datetime(&wall);
        match (wall.year(), wall.month(), wall.day(), wall.hour()) {
            (2026, 3, 8, 0..=1) => standard,
            (2026, 3, 8, 2) => LocalResult::None,
            (2026, 11, 1, 1) => LocalResult::Ambiguous(daylight.unwrap(), standard.unwrap()),
            _ => daylight,
        }
    }

    #[test]
    fn a_time_the_clocks_skip_is_refused() {
        let at = |s: &str| {
            new_york(NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()).unwrap()
        };
        let parse_at = |text: &str, now| parse_with(text, now, new_york);
        // 2026-03-08 02:30 doesn't exist in New York.
        let now = at("2026-03-08 00:30");
        assert!(
            parse_at("02:30", now)
                .unwrap_err()
                .to_string()
                .contains("skip")
        );
        assert!(
            parse_at("2026-03-08 02:30", now)
                .unwrap_err()
                .to_string()
                .contains("skip")
        );
        // Already past that day, it means the next.
        let now = at("2026-03-08 05:00");
        assert_eq!(
            parse_at("02:30", now).unwrap(),
            at("2026-03-09 02:30").timestamp_millis()
        );
    }

    #[test]
    fn a_repeated_hour_is_the_one_ahead() {
        let parse_at = |text: &str, now| parse_with(text, now, new_york);
        // 2026-11-01 01:30 happens twice.
        let wall = NaiveDateTime::parse_from_str("2026-11-01 01:30", "%Y-%m-%d %H:%M").unwrap();
        let chrono::LocalResult::Ambiguous(a, b) = new_york(wall) else {
            panic!("the hour repeats")
        };
        let (first, last) = (a.min(b), a.max(b));
        assert_eq!(last - first, chrono::Duration::hours(1));
        assert_eq!(
            parse_at("01:30", first - chrono::Duration::minutes(10)).unwrap(),
            first.timestamp_millis()
        );
        assert_eq!(
            parse_at("01:30", first + chrono::Duration::minutes(10)).unwrap(),
            last.timestamp_millis()
        );
    }
}
