//! `chasm agent heartbeat`: have chasm wake an agent later, once or on an
//! interval, instead of the agent sleeping inside its turn.

use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, Local, NaiveDateTime, NaiveTime, TimeZone};
use clap::{ArgGroup, Subcommand};
use chasm_model::SessionId;
use chasm_protocol::{
    Action, Created, FetchBody, FetchError, FetchReq, Heartbeat, HeartbeatCadence, HeartbeatEnd,
};
use std::path::PathBuf;
use std::time::Duration;

use super::{Ctx, me, now_ms, parse_duration, prompt};

#[derive(Subcommand)]
pub enum HeartbeatCmd {
    /// Wake an agent with a prompt, once (--in, --at) or every so often
    /// (--every). Run inside an agent, it wakes that agent. The prompt is
    /// sent once the agent is idle and nothing you typed waits ahead of it
    #[command(group(ArgGroup::new("when").required(true).args(["every", "inside", "at"])))]
    Add {
        /// What to tell the agent when it wakes; else --file, else stdin
        prompt: Option<String>,
        /// Read the prompt from this file
        #[arg(long, conflicts_with = "prompt")]
        file: Option<PathBuf>,
        /// Wake it every 10m, 2h or 1d, at least 1m, from now
        #[arg(long, value_parser = parse_duration)]
        every: Option<Duration>,
        /// Wake it once, in 20m or 1h
        #[arg(long = "in", id = "inside", value_parser = parse_duration)]
        inside: Option<Duration>,
        /// Wake it once at 23:00 (the next one), 2026-12-08 07:30, or an
        /// RFC 3339 time
        #[arg(long)]
        at: Option<String>,
        /// End it this long after adding it, such as 3h
        #[arg(long, value_parser = parse_duration, requires = "every")]
        expires_in: Option<Duration>,
        /// End it after waking the agent this many times
        #[arg(long, requires = "every")]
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
            inside,
            at,
            expires_in,
            max_runs,
            name,
            agent,
        } => {
            let session = target(ctx, agent.as_deref())?;
            let text = prompt(text, file, true)?;
            let now = now_ms();
            let cadence = match (every, inside, at) {
                (Some(every), ..) => HeartbeatCadence::Every {
                    every_ms: millis(every)?,
                },
                (None, Some(inside), _) => HeartbeatCadence::At {
                    at_ms: now.saturating_add(i64::try_from(millis(inside)?)?),
                },
                (None, None, Some(at)) => HeartbeatCadence::At {
                    at_ms: parse_at(&at, Local::now())?,
                },
                (None, None, None) => bail!("say when: --every, --in or --at"),
            };
            let created = ctx.act(Action::AddHeartbeat {
                session,
                prompt: text,
                name,
                cadence,
                expires_in_ms: expires_in.map(millis).transpose()?,
                max_runs,
                from: me(),
            })?;
            let Some(Created::Heartbeat { id }) = created else {
                bail!("chasmd didn't say what it made");
            };
            match cadence {
                HeartbeatCadence::At { at_ms } => {
                    println!("wake-up {id}: at {}", clock(at_ms, now));
                }
                HeartbeatCadence::Every { every_ms } => println!(
                    "heartbeat {id}: every {}, first at {}",
                    chasm_daemon::schedule::every_text(every_ms),
                    clock(now.saturating_add(i64::try_from(every_ms)?), now)
                ),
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
            ctx.act(Action::RemoveHeartbeat {
                session,
                heartbeat: heartbeat.clone(),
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

fn heartbeats(ctx: &mut Ctx<'_>, session: SessionId) -> Result<Vec<Heartbeat>> {
    match ctx.chasmd.fetch(FetchReq::Heartbeats { session })? {
        Ok(FetchBody::Heartbeats { heartbeats }) => Ok(heartbeats),
        Ok(other) => bail!("unexpected fetch result {other:?}"),
        Err(FetchError::NotFound {}) => bail!("no session {session}"),
        Err(e) => bail!("cannot list heartbeats: {e:?}"),
    }
}

fn millis(d: Duration) -> Result<u64> {
    u64::try_from(d.as_millis()).map_err(|_| anyhow!("that is too long"))
}

/// `ms` as the local `HH:MM`, with the date when it isn't today.
fn clock(ms: i64, now: i64) -> String {
    let at = |ms| Local.timestamp_millis_opt(ms).single();
    match (at(ms), at(now)) {
        (Some(t), Some(n)) if t.date_naive() == n.date_naive() => t.format("%H:%M").to_string(),
        (Some(t), _) => t.format("%Y-%m-%d %H:%M").to_string(),
        _ => ms.to_string(),
    }
}

fn line(beat: &Heartbeat, now: i64) -> String {
    let when = match beat.cadence {
        HeartbeatCadence::At { at_ms } => format!("once at {}", clock(at_ms, now)),
        HeartbeatCadence::Every { every_ms } => {
            format!("every {}", chasm_daemon::schedule::every_text(every_ms))
        }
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
                HeartbeatEnd::Settled {} => "agent settled",
            };
            out += &format!("  ended: {why} at {}", clock(at, now));
        }
        None => {
            if beat.pending_ms.is_some() {
                out += "  due, waiting for the agent";
            } else if let Some(next) = beat.next_ms {
                out += &format!("  next {}", clock(next, now));
            }
            if matches!(beat.cadence, HeartbeatCadence::Every { .. }) {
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
    let text = text.trim();
    if let Ok(time) = NaiveTime::parse_from_str(text, "%H:%M") {
        let today = now.date_naive();
        for date in [today, today.succ_opt().unwrap_or(today)] {
            if let Some(at) = local(date.and_time(time))
                && at > now
            {
                return Ok(at.timestamp_millis());
            }
        }
        bail!("{text} doesn't exist today or tomorrow in this time zone");
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M") {
        return local(dt)
            .map(|at| at.timestamp_millis())
            .ok_or_else(|| anyhow!("{text} doesn't exist in this time zone"));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Ok(dt.timestamp_millis());
    }
    bail!("{text:?} is not a time: use 23:00, \"2026-12-08 07:30\" or an RFC 3339 time")
}

fn local(dt: NaiveDateTime) -> Option<DateTime<Local>> {
    Local.from_local_datetime(&dt).earliest()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Local> {
        local(NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()).unwrap()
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
}
