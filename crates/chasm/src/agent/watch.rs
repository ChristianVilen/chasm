//! `chasm agent watch`: propose a background watch for the user to review
//! and start in the app, and list, inspect, pause, resume or stop an
//! agent's watches.

use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use chasm_model::{SessionId, file_name, short_paths};
use chasm_protocol::{
    Action, Created, FetchBody, FetchError, FetchReq, FindingId, WatchDetail, WatchEnd,
    WatchFinding, WatchId, WatchLifetime, WatchPause, WatchProposal, WatchRunOutcome, WatchScope,
    WatchStage, WatchState, WatchSummary, WatchTrigger,
};
use chrono::{Local, TimeZone};
use clap::Subcommand;

use super::{Ctx, me};
use chasm_core::clock::now_ms;

#[derive(Subcommand)]
pub enum WatchCmd {
    /// Propose a watch, as JSON, for the user to review and start in the
    /// app. It never runs until they do. Prints its ID and anything that
    /// keeps it from starting
    Propose {
        /// Read the proposal from this file, `-` for stdin
        #[arg(long)]
        file: PathBuf,
        /// A watch this one takes the place of once the user starts it
        #[arg(long)]
        replaces: Option<String>,
        /// The agent it's for, from outside any agent
        #[arg(long)]
        agent: Option<String>,
    },
    /// List an agent's watches: drafts, active and paused ones, then the
    /// latest ended ones
    List {
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show a watch's brief, sources, programs and recent checks
    Show {
        watch: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print an agent's findings, or one watch's, newest first
    Findings {
        watch: Option<String>,
        /// How many
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Only those older than this finding number
        #[arg(long)]
        before: Option<i64>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Pause a running watch and cancel its check in progress
    Pause {
        watch: String,
        #[arg(long)]
        agent: Option<String>,
    },
    /// Resume a paused watch as the user started it, keeping what it
    /// remembers; it checks once right away. Refused while a program no
    /// longer matches its pin: the user resumes that one in the app
    Resume {
        watch: String,
        #[arg(long)]
        agent: Option<String>,
    },
    /// End a watch, or discard a draft
    Stop {
        watch: String,
        #[arg(long)]
        agent: Option<String>,
    },
}

/// The agent a command is about: the caller, or `--agent` from outside any
/// agent. An agent manages only its own watches.
fn target(ctx: &Ctx<'_>, agent: Option<&str>) -> Result<SessionId> {
    match (me(), agent) {
        (Some(me), None) => Ok(me),
        (Some(me), Some(agent)) => {
            let id = ctx.resolve(agent)?.id();
            if id != me {
                bail!("an agent manages only its own watches");
            }
            Ok(id)
        }
        (None, Some(agent)) => Ok(ctx.resolve(agent)?.id()),
        (None, None) => bail!("run it inside an agent, or name one with --agent"),
    }
}

pub fn run(ctx: &mut Ctx<'_>, cmd: WatchCmd) -> Result<()> {
    match cmd {
        WatchCmd::Propose {
            file,
            replaces,
            agent,
        } => {
            let session = target(ctx, agent.as_deref())?;
            let proposal = read_proposal(&file)?;
            let created = ctx.act(Action::ProposeWatch {
                session,
                proposal: Box::new(proposal),
                replaces: replaces.map(WatchId),
                from: me(),
            })?;
            let Some(Created::Watch { id, rev }) = created else {
                bail!("chasmd didn't say what it made");
            };
            println!(
                "watch {}: a draft (revision {}) for the user to review and start in the app",
                id.0, rev.0
            );
            // The draft's problems, where chasmd shows them.
            match detail(ctx, session, &id) {
                Ok(detail) if !detail.spec.problems.is_empty() => {
                    println!("it can't start until these are fixed:");
                    for problem in &detail.spec.problems {
                        println!("  - {problem}");
                    }
                }
                Ok(_) => {}
                Err(_) => println!(
                    "see what keeps it from starting: chasm agent watch show {}",
                    id.0
                ),
            }
        }
        WatchCmd::List { agent, json } => {
            let session = target(ctx, agent.as_deref())?;
            let watches = match ctx.chasmd.fetch(FetchReq::Watches {
                scope: WatchScope::Session { session },
            })? {
                Ok(FetchBody::Watches { watches }) => watches,
                Ok(other) => bail!(crate::unexpected("fetch result", other)),
                Err(e) => bail!("cannot list watches: {}", fetch_error(e)),
            };
            if json {
                println!("{}", serde_json::to_string(&watches)?);
            } else if watches.is_empty() {
                println!("no watches");
            } else {
                let now = now_ms();
                for watch in &watches {
                    println!("{}", line(watch, now));
                }
            }
        }
        WatchCmd::Show { watch, agent, json } => {
            let session = target(ctx, agent.as_deref())?;
            let detail = detail(ctx, session, &WatchId(watch))?;
            if json {
                println!("{}", serde_json::to_string(&detail)?);
            } else {
                print!("{}", show(&detail, now_ms()));
            }
        }
        WatchCmd::Findings {
            watch,
            limit,
            before,
            agent,
            json,
        } => {
            let session = target(ctx, agent.as_deref())?;
            let (findings, more) = match ctx.chasmd.fetch(FetchReq::WatchFindings {
                session,
                watch: watch.map(WatchId),
                before: before.map(FindingId),
                limit,
            })? {
                Ok(FetchBody::WatchFindings { findings, more }) => (findings, more),
                Ok(other) => bail!(crate::unexpected("fetch result", other)),
                Err(e) => bail!("cannot read findings: {}", fetch_error(e)),
            };
            if json {
                println!("{}", serde_json::to_string(&findings)?);
            } else if findings.is_empty() {
                println!("no findings");
            } else {
                let now = now_ms();
                for finding in &findings {
                    print!("{}", finding_text(finding, now));
                }
                if let (true, Some(last)) = (more, findings.last()) {
                    println!("older ones remain: --before {}", last.id.0);
                }
            }
        }
        WatchCmd::Pause { watch, agent } => {
            let session = target(ctx, agent.as_deref())?;
            let watch = WatchId(watch);
            ctx.act(Action::PauseWatch {
                session,
                watch: watch.clone(),
            })?;
            println!("paused {}", watch.0);
        }
        WatchCmd::Resume { watch, agent } => {
            let session = target(ctx, agent.as_deref())?;
            let watch = WatchId(watch);
            ctx.act(Action::ResumeWatch {
                session,
                watch: watch.clone(),
            })?;
            println!("resumed {}", watch.0);
        }
        WatchCmd::Stop { watch, agent } => {
            let session = target(ctx, agent.as_deref())?;
            let watch = WatchId(watch);
            ctx.act(Action::StopWatch {
                session,
                watch: watch.clone(),
            })?;
            println!("stopped {}", watch.0);
        }
    }
    Ok(())
}

/// The proposal in `file`, or stdin for `-`.
fn read_proposal(file: &std::path::Path) -> Result<WatchProposal> {
    let text = if file == std::path::Path::new("-") {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
        text
    } else {
        std::fs::read_to_string(file).map_err(|e| anyhow!("cannot read {}: {e}", file.display()))?
    };
    serde_json::from_str(&text).map_err(|e| anyhow!("not a watch proposal: {e}"))
}

fn fetch_error(e: FetchError) -> String {
    match e {
        FetchError::NotFound {} => "not found".to_owned(),
        FetchError::Internal { message } => message,
        other => format!("{other:?}"),
    }
}

fn detail(ctx: &mut Ctx<'_>, session: SessionId, watch: &WatchId) -> Result<WatchDetail> {
    match ctx.chasmd.fetch(FetchReq::Watch {
        session,
        watch: watch.clone(),
    })? {
        Ok(FetchBody::Watch { watch }) => Ok(*watch),
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(FetchError::NotFound {}) => bail!("no watch {}", watch.0),
        Err(e) => bail!("cannot read watch {}: {}", watch.0, fetch_error(e)),
    }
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

fn state_text(state: &WatchState, now: i64) -> String {
    match state {
        WatchState::Draft {} => "draft, waiting for the user to start it".to_owned(),
        WatchState::Active {} => "active".to_owned(),
        WatchState::Paused { reason, since_ms } => {
            let why = match reason {
                WatchPause::User {} => "by the user".to_owned(),
                WatchPause::Failures { count, last } => {
                    format!("after {count} failed checks: {last}")
                }
                WatchPause::Inconclusive { count } => {
                    format!("after {count} inconclusive checks")
                }
                WatchPause::Blocked { detail } => format!("blocked: {detail}"),
                WatchPause::Unsupported { detail } => format!("unsupported: {detail}"),
                WatchPause::ExecutableChanged { path } => {
                    format!("{} changed since it was reviewed", file_name(path))
                }
                WatchPause::ModelUnavailable { detail } => {
                    format!("its model is unavailable: {detail}")
                }
                WatchPause::Other { detail } => short_paths(detail),
            };
            format!("paused {why} since {}", clock(*since_ms, now))
        }
        WatchState::Ended { reason, at_ms } => {
            let why = match reason {
                WatchEnd::Stopped {} => "stopped".to_owned(),
                WatchEnd::Discarded {} => "discarded".to_owned(),
                WatchEnd::Matched { .. } => "reported its finding".to_owned(),
                WatchEnd::Expired {} => "expired".to_owned(),
                WatchEnd::MaxRuns {} => "ran its checks".to_owned(),
                WatchEnd::Archived {} => "agent archived".to_owned(),
                WatchEnd::Replaced { by } => format!("replaced by {}", by.0),
                WatchEnd::Other { detail } => detail.clone(),
            };
            format!("ended: {why} at {}", clock(*at_ms, now))
        }
    }
}

fn kind(trigger: WatchTrigger, lifetime: WatchLifetime) -> String {
    let trigger = match trigger {
        WatchTrigger::New {} => "new items",
        WatchTrigger::FirstQualifying {} => "qualifying items",
        WatchTrigger::Crossing {} => "items turning into a match",
        WatchTrigger::Changed {} => "changed items",
    };
    let lifetime = match lifetime {
        WatchLifetime::Ongoing {} => "until stopped",
        WatchLifetime::Once {} => "once",
    };
    format!("{trigger}, {lifetime}")
}

fn line(w: &WatchSummary, now: i64) -> String {
    let mut out = format!(
        "{}  {}  every {}  {}  {}",
        w.id.0,
        w.title,
        chasm_protocol::every_text(w.every_ms),
        kind(w.trigger, w.lifetime),
        state_text(&w.state, now)
    );
    if let Some(next) = w.next_ms {
        out += &format!("  next {}", clock(next, now));
    }
    if w.attempts > 0 {
        out += &format!("  checked {}", w.attempts);
    }
    if w.findings > 0 {
        out += &format!("  findings {}", w.findings);
    }
    out
}

fn show(d: &WatchDetail, now: i64) -> String {
    let (w, spec) = (&d.summary, &d.spec);
    let p = &spec.proposal;
    let mut out = format!("{}  {}\n", w.id.0, w.title);
    out += &format!("state: {}\n", state_text(&w.state, now));
    out += &format!(
        "revision {}{}, profile {}\n",
        spec.rev.0,
        match w.confirmed {
            Some(rev) => format!(" (started at {})", rev.0),
            None => String::new(),
        },
        spec.profile
    );
    out += &format!(
        "every {}: {}\n",
        chasm_protocol::every_text(p.every_ms),
        kind(p.trigger, p.lifetime),
    );
    out += &match (&p.model, p.judged()) {
        (_, false) => "matches: every record (no model)\n".to_owned(),
        (Some(m), true) => format!(
            "matches: {}\nmodel: {} {}\n",
            p.matches,
            m.harness.as_str(),
            m.model
        ),
        (None, true) => format!("matches: {}\nmodel: not chosen\n", p.matches),
    };
    if !p.brief.is_empty() {
        out += &format!("brief:\n  {}\n", p.brief.replace('\n', "\n  "));
    }
    for (source, exe) in p.sources.iter().zip(&spec.executables) {
        out += &format!(
            "source {}: {}\n  covers {}\n",
            source.source,
            serde_json::to_string(&source.argv).unwrap_or_default(),
            source.coverage
        );
        if let Some(exe) = exe {
            out += &format!("  runs {} (sha256 {})\n", exe.path, exe.sha256);
        }
    }
    for caveat in &p.caveats {
        out += &format!("caveat: {caveat}\n");
    }
    for problem in &spec.problems {
        out += &format!("problem: {problem}\n");
    }
    if let Some(old) = &spec.replaces {
        out += &format!("replaces {}\n", old.0);
    }
    for run in d.runs.iter().take(5) {
        let outcome = match &run.outcome {
            Some(o) => outcome_text(o),
            None if run.ended_ms.is_none() => "running".to_owned(),
            None => "unknown".to_owned(),
        };
        out += &format!("check {}: {outcome}\n", clock(run.started_ms, now));
    }
    out
}

fn stage_text(stage: &WatchStage) -> &'static str {
    match stage {
        WatchStage::Lookup {} => "running a source",
        WatchStage::Parse {} => "reading a source's output",
        WatchStage::Model {} => "running the checking agent",
        WatchStage::Validate {} => "checking the agent's reply",
        WatchStage::Commit {} => "recording the result",
    }
}

fn outcome_text(o: &WatchRunOutcome) -> String {
    match o {
        WatchRunOutcome::Ok {
            records,
            yes,
            alerts,
            finding,
            baseline,
            ..
        } => {
            let mut out = format!("{records} items, {yes} matching");
            if *baseline {
                out += ", recorded as the baseline";
            } else if *alerts > 0 {
                out += &format!(", {alerts} reported");
            }
            if let Some(f) = finding {
                out += &format!(" in finding #{}", f.0);
            }
            out
        }
        WatchRunOutcome::Inconclusive { records, unknown } => {
            format!("inconclusive: {unknown} of {records} items uncertain")
        }
        WatchRunOutcome::Blocked { reason } => format!("blocked: {reason}"),
        WatchRunOutcome::Failed { stage, reason } => {
            format!("failed {}: {reason}", stage_text(stage))
        }
        WatchRunOutcome::TimedOut { stage } => format!("timed out {}", stage_text(stage)),
        WatchRunOutcome::Cancelled {} => "cancelled".to_owned(),
        WatchRunOutcome::Interrupted {} => "interrupted when chasmd stopped".to_owned(),
    }
}

fn finding_text(f: &WatchFinding, now: i64) -> String {
    let (one, many) = match f.changed {
        true => ("change", "changes"),
        false => ("item", "items"),
    };
    let n = f.items.len();
    let mut out = format!(
        "#{} {} · {n} {}\n",
        f.id.0,
        clock(f.at_ms, now),
        if n == 1 { one } else { many }
    );
    for item in &f.items {
        out += &format!("  {}: {}\n", item.key.id, item.summary);
        if !item.reason.is_empty() {
            out += &format!("    {}\n", item.reason);
        }
        if let Some(link) = &item.link {
            out += &format!("    {link}\n");
        }
    }
    if f.ended {
        out += "  the watch ended with it\n";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_skill_s_example_is_a_proposal() {
        let skill = chasm_core::skill::WATCH;
        let blocks: Vec<&str> = (skill.split("```json\n").skip(1))
            .map(|block| &block[..block.find("```").unwrap()])
            .collect();
        assert_eq!(blocks.len(), 1);
        let raw: serde_json::Value = serde_json::from_str(blocks[0]).unwrap();
        let proposal: WatchProposal = serde_json::from_value(raw.clone()).unwrap();
        assert!(proposal.judged() && !proposal.brief.trim().is_empty() && proposal.model.is_some());
        // Catches misspelled or unknown fields that serde ignores.
        assert_eq!(serde_json::to_value(&proposal).unwrap(), raw);
        // Inline plain-text snippet deserializes as a text source.
        let text = r#""output": {"Text": {}}, "key": {"Constant": {"key": "page"}}"#;
        assert!(skill.contains(text));
        let source: chasm_protocol::WatchSource = serde_json::from_str(&format!(
            r#"{{"source": "status", "argv": ["curl"], {text}, "coverage": "the page"}}"#
        ))
        .unwrap();
        assert_eq!(source.output, chasm_protocol::WatchOutput::Text {});
    }

    #[test]
    fn a_batch_of_changes_reads_as_such() {
        let finding: WatchFinding = serde_json::from_value(serde_json::json!({
            "id": 3, "watch": "w1", "run": 1, "title": "Status page", "at_ms": 0, "changed": true,
            "items": [{ "key": { "source": "status", "id": "page" },
                        "summary": "Degraded performance", "reason": "", "link": null }]
        }))
        .unwrap();
        assert_eq!(
            finding_text(&finding, 0),
            format!(
                "#3 {} · 1 change\n  page: Degraded performance\n",
                clock(0, 0)
            )
        );
    }

    #[test]
    fn a_pause_names_a_program_by_its_file_name() {
        let paused = |reason| WatchState::Paused {
            reason,
            since_ms: 0,
        };
        let changed = paused(WatchPause::ExecutableChanged {
            path: "/tmp/chasm-routed-4248cda1/fixture/feed".into(),
        });
        assert!(state_text(&changed, 0).starts_with("paused feed changed since it was reviewed"));
        let other = paused(WatchPause::Other {
            detail: "cannot read /opt/tools/bin/feed: denied".into(),
        });
        assert!(state_text(&other, 0).starts_with("paused cannot read feed: denied since"));
    }

    #[test]
    fn a_proposal_reads_from_json_with_its_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p.json");
        std::fs::write(
            &file,
            r#"{"title":"Issues","brief":"b","matches":"m","trigger":{"New":{}},
                "lifetime":{"Once":{}},"every_ms":900000,
                "sources":[{"source":"issues","argv":["feed"],"records":"/data",
                  "key":{"Pointer":{"pointer":"/id"}},"coverage":"newest 30"}]}"#,
        )
        .unwrap();
        let p = read_proposal(&file).unwrap();
        assert_eq!(p.lifetime, WatchLifetime::Once {});
        assert!(p.model.is_none() && p.seeds.is_empty());
        std::fs::write(&file, "{}").unwrap();
        assert!(
            read_proposal(&file)
                .unwrap_err()
                .to_string()
                .contains("not a watch proposal")
        );
    }
}
