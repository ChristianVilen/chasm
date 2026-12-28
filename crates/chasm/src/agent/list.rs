//! `chasm agent list`.

use anyhow::{Result, bail};
use chasm_core::clock::now_ms;
use chasm_protocol::SessionRole;

use super::address::Agent;
use super::{Ctx, automation, digest, me};

/// Which agents `list` shows.
pub(super) struct Filter {
    /// Only this project's, by name.
    pub project: Option<String>,
    /// Only those of the caller's worktree.
    pub here: bool,
    /// Only those the calling session started.
    pub children: bool,
    /// Archived ones too.
    pub archived: bool,
}

pub(super) fn run(ctx: &mut Ctx<'_>, filter: Filter, json: bool) -> Result<()> {
    let Filter {
        project,
        here,
        children,
        archived,
    } = filter;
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
    let parent = match (children, me) {
        (false, _) => None,
        (true, Some(me)) => Some(me),
        (true, None) => bail!("--children lists the agents of the calling one: run it in an agent"),
    };
    let now = now_ms();
    let mut shown: Vec<Agent> = ctx
        .agents
        .agents
        .iter()
        .filter(|a| archived || !a.archived())
        // `chasm automation show` lists an automation's runs.
        .filter(|a| a.summary.role != (SessionRole::AutomationRun {}))
        .filter(|a| project.is_none() || a.project == project)
        .filter(|a| here.is_none() || a.summary.worktree == here)
        .filter(|a| parent.is_none() || a.summary.parent == parent)
        .cloned()
        .collect();
    let rank = |a: &Agent| match digest::State::of(a) {
        digest::State::NeedsYou => 0,
        digest::State::Failed => 1,
        digest::State::Working => 2,
        digest::State::Idle => 3,
        digest::State::Archived => 4,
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
            let live = ctx.live(agent.id()).ok();
            let mut line = digest::summary_json(agent, now, live.as_ref().map(|l| &l.state));
            line["you"] = (me == Some(agent.id())).into();
            println!("{line}");
        }
        return Ok(());
    }
    // Runs are in no list of agents, but the user is as wanted by them.
    let runs = match here.is_none() && parent.is_none() {
        true => automation::waiting(ctx, project.as_deref()),
        false => 0,
    };
    let runs = match runs {
        0 => None,
        1 => Some("1 automation run waits".to_owned()),
        n => Some(format!("{n} automation runs wait")),
    }
    .map(|runs| format!("{runs} for the user: `chasm automation list`"));
    if shown.is_empty() {
        println!("no agents");
        if let Some(runs) = runs {
            println!("{runs}");
        }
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
    if let Some(runs) = runs {
        println!("{runs}");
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

#[cfg(test)]
mod tests {
    use super::{Line, table};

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
