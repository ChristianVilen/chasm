//! `chasm history`: searches every harness's past sessions, as the app's ⌘K
//! does, lists them a page at a time, as its History does, and shows one's
//! conversation, paged by turns.
//!
//! A session chasm runs is named by its agent address; any other by
//! `<harness>:<native-id>`. Conversations come from chasmd's history index,
//! whose search matches prompts and replies but not tool calls.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};
use chasm_core::channel::ChannelPaths;
use chasm_model::Harness;
use chasm_protocol::{
    Action, Created, FetchBody, FetchError, FetchReq, HistoryCursor, HistoryFilter, HistoryHit,
    HistoryMessage, HistoryResume,
};
use serde_json::json;

use crate::agent::address::{Agents, handle};
use crate::agent::digest::{age, one_line};
use crate::agent::{Ctx, rejection};
use chasm_core::clock::now_ms;

#[derive(Args)]
pub struct HistoryCmd {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find past sessions of every harness whose title, directory or
    /// messages contain every word; one per line: its ref, age, place,
    /// title and the matching message
    Search {
        /// Words to find; the last matches as a prefix
        #[arg(required = true)]
        words: Vec<String>,
        #[arg(long, default_value_t = 10)]
        limit: u32,
        /// One JSON object per hit
        #[arg(long)]
        json: bool,
    },
    /// List past sessions of every harness a page at a time, most
    /// recently active first, as the app's History does: every session,
    /// or those whose title, directory or messages contain every word
    List {
        /// Words to find; the last matches as a prefix
        words: Vec<String>,
        /// Only sessions of this harness (claude, pi, agy, codex)
        #[arg(long, value_parser = parse_harness)]
        harness: Option<Harness>,
        /// Only sessions active in the last this many days
        #[arg(long)]
        days: Option<u32>,
        /// Also list sessions other tools started, which the config's
        /// `history.hidden_sources` name
        #[arg(long)]
        hidden: bool,
        /// Start after this place, the `next` a page before printed
        #[arg(long)]
        after: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// One JSON object per hit, then one with `next`
        #[arg(long)]
        json: bool,
    },
    /// Show a session's prompts and replies, a page of turns at a time:
    /// the latest by default. Tool calls aren't shown
    Show {
        /// An agent address or a `<harness>:<id>` ref from `search`
        #[arg(value_name = "REF")]
        reference: String,
        /// Turns per page
        #[arg(long, default_value_t = 10)]
        turns: usize,
        /// Start at this turn, counting from 1, instead of showing the
        /// latest
        #[arg(long)]
        from: Option<usize>,
        #[arg(long)]
        json: bool,
    },
}

/// The harness and native ID a `<harness>:<id>` ref names.
pub fn history_ref(reference: &str) -> Option<(Harness, &str)> {
    let (harness, id) = reference.split_once(':')?;
    let harness = Harness::parse(harness)?;
    (!id.is_empty()).then_some((harness, id))
}

pub fn run(paths: &ChannelPaths, cmd: HistoryCmd) -> Result<()> {
    let mut ctx = Ctx::connect(paths)?;
    match cmd.command {
        Command::Search { words, limit, json } => search(&mut ctx, &words.join(" "), limit, json),
        Command::List {
            words,
            harness,
            days,
            hidden,
            after,
            limit,
            json,
        } => {
            let after = after.as_deref().map(parse_cursor).transpose()?;
            let filter = HistoryFilter {
                harness,
                since_ms: days.map(|d| now_ms() - i64::from(d) * 86_400_000),
                hidden,
                ..HistoryFilter::default()
            };
            list(&mut ctx, &words.join(" "), filter, after, limit, json)
        }
        Command::Show {
            reference,
            turns,
            from,
            json,
        } => show(&mut ctx, &reference, turns.max(1), from, json),
    }
}

/// How a hit is named: the agent running it, else `<harness>:<id>`.
fn hit_ref(agents: &Agents, hit: &HistoryHit) -> String {
    match hit.session {
        Some(session) => agents.name(session),
        None => format!("{}:{}", hit.harness.as_str(), hit.native_id),
    }
}

/// Where `cwd` is: `project:worktree` for a registered worktree, else the
/// directory, under `~` when in the home directory.
fn place(agents: &Agents, cwd: Option<&str>) -> String {
    let Some(cwd) = cwd else {
        return "?".to_owned();
    };
    let owner = agents
        .worktrees
        .iter()
        .filter(|w| Path::new(cwd).starts_with(&w.path))
        .max_by_key(|w| w.path.len());
    if let Some(w) = owner {
        let project = agents.projects.get(&w.project).map_or("?", String::as_str);
        let name = handle(&w.path).unwrap_or(&w.path);
        return match project == name {
            true => project.to_owned(),
            false => format!("{project}:{name}"),
        };
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
    chasm_core::new_project::tilde(Path::new(cwd), home.as_deref().map(Path::new))
}

fn parse_harness(s: &str) -> Result<Harness, String> {
    Harness::parse(&s.to_lowercase()).ok_or_else(|| format!("no harness {s:?}"))
}

/// A cursor as `list` prints it: `<last_ms>:<id>`.
fn parse_cursor(s: &str) -> Result<HistoryCursor> {
    let (last_ms, id) = s
        .split_once(':')
        .and_then(|(m, i)| Some((m.parse().ok()?, i.parse().ok()?)))
        .ok_or_else(|| anyhow!("--after takes the `next` a page printed, not {s:?}"))?;
    Ok(HistoryCursor { last_ms, id })
}

fn list(
    ctx: &mut Ctx<'_>,
    query: &str,
    filter: HistoryFilter,
    after: Option<HistoryCursor>,
    limit: u32,
    json: bool,
) -> Result<()> {
    let (hits, next, indexing) = match ctx.chasmd.fetch(FetchReq::BrowseHistory {
        query: query.to_owned(),
        filter,
        after,
        limit,
    })? {
        Ok(FetchBody::BrowseHistory {
            hits,
            next,
            indexing,
        }) => (hits, next, indexing),
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(FetchError::Internal { message }) => bail!("listing failed: {message}"),
        Err(e) => bail!("listing failed: {e:?}"),
    };
    print_hits(ctx, &hits, json)?;
    let next = next.map(|n| format!("{}:{}", n.last_ms, n.id));
    match (json, &next) {
        (true, _) => println!("{}", json!({ "next": next })),
        (false, Some(next)) => eprintln!("chasm: more with --after {next}"),
        (false, None) => {}
    }
    if hits.is_empty() && !json {
        eprintln!("chasm: no past session matches");
    }
    if indexing {
        eprintln!("chasm: still reading the history; older sessions may be missing");
    }
    Ok(())
}

fn search(ctx: &mut Ctx<'_>, query: &str, limit: u32, json: bool) -> Result<()> {
    let (hits, indexing) = match ctx.chasmd.fetch(FetchReq::SearchHistory {
        query: query.to_owned(),
        limit,
        profile: None,
    })? {
        Ok(FetchBody::SearchHistory { hits, indexing }) => (hits, indexing),
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(FetchError::Internal { message }) => bail!("search failed: {message}"),
        Err(e) => bail!("search failed: {e:?}"),
    };
    print_hits(ctx, &hits, json)?;
    if hits.is_empty() {
        eprintln!("chasm: no past session matches");
    }
    if indexing {
        eprintln!("chasm: still reading the history; older sessions may be missing");
    }
    Ok(())
}

/// One line per hit: its ref, age, place, title and the matching message.
fn print_hits(ctx: &Ctx<'_>, hits: &[HistoryHit], json: bool) -> Result<()> {
    let now = now_ms();
    for hit in hits {
        let reference = hit_ref(&ctx.agents, hit);
        if json {
            let mut line = serde_json::to_value(hit)?;
            line["ref"] = reference.into();
            println!("{line}");
            continue;
        }
        let mut line = format!(
            "{reference}  {} ago  {}  {}",
            age(now - hit.last_ms),
            place(&ctx.agents, hit.cwd.as_deref()),
            match hit.title.is_empty() {
                true => "(untitled)".to_owned(),
                false => one_line(&hit.title, 80),
            }
        );
        if let Some(snippet) = &hit.snippet {
            let who = if snippet.user { "you" } else { "agent" };
            let _ = write!(line, "  · {who}: {}", one_line(&snippet.text, 120));
        }
        println!("{line}");
    }
    Ok(())
}

/// `harness`'s past session `native_id`, as chasmd's history holds it.
fn session(ctx: &mut Ctx<'_>, harness: Harness, native_id: &str) -> Result<HistoryHit> {
    let what = FetchReq::HistorySession {
        harness,
        native_id: native_id.to_owned(),
    };
    match ctx.chasmd.fetch(what)? {
        Ok(FetchBody::HistorySession { hit }) => Ok(*hit),
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(FetchError::NotFound {}) => {
            bail!("no {} session {native_id} in the history", harness.as_str())
        }
        Err(e) => bail!(crate::fetch_failed("reading the history", e)),
    }
}

/// The prompts and replies of `harness`'s past session `native_id`,
/// oldest first.
fn messages(ctx: &mut Ctx<'_>, harness: Harness, native_id: &str) -> Result<Vec<HistoryMessage>> {
    /// Messages per fetch: as many as chasmd answers at once.
    const PAGE: u32 = 100;
    let mut pages = Vec::new();
    let mut before = None;
    loop {
        let what = FetchReq::HistoryMessages {
            harness,
            native_id: native_id.to_owned(),
            before,
            limit: PAGE,
        };
        let (page, earlier) = match ctx.chasmd.fetch(what)? {
            Ok(FetchBody::HistoryMessages { messages, earlier }) => (messages, earlier),
            Ok(other) => bail!(crate::unexpected("fetch result", other)),
            Err(FetchError::NotFound {}) => {
                bail!("no {} session {native_id} in the history", harness.as_str())
            }
            Err(e) => bail!(crate::fetch_failed("reading the history", e)),
        };
        before = page.first().map(|m| m.id);
        pages.push(page);
        if !earlier || before.is_none() {
            break;
        }
    }
    Ok(pages
        .into_iter()
        .rev()
        .flatten()
        .filter(|m| m.tool.is_none() && m.notice.is_none())
        .collect())
}

/// The harness and native session ID `reference` names: a history ref, or
/// an agent, by the session its latest run opened.
fn native(ctx: &mut Ctx<'_>, reference: &str) -> Result<(Harness, String)> {
    if let Some((harness, id)) = history_ref(reference) {
        return Ok((harness, id.to_owned()));
    }
    let agent = ctx.resolve(reference)?;
    let live = ctx.live(agent.id())?;
    match live.state.provider_session {
        Some(id) => Ok((agent.summary.harness, id)),
        None => bail!("{} has no transcript yet", agent.address),
    }
}

struct Turn<'a> {
    prompt: Option<&'a HistoryMessage>,
    replies: Vec<&'a HistoryMessage>,
}

fn show(
    ctx: &mut Ctx<'_>,
    reference: &str,
    per_page: usize,
    from: Option<usize>,
    json: bool,
) -> Result<()> {
    let (harness, native_id) = native(ctx, reference)?;
    let session = session(ctx, harness, &native_id)?;
    let messages = messages(ctx, harness, &native_id)?;
    let mut turns: Vec<Turn<'_>> = Vec::new();
    for m in &messages {
        match (m.user, turns.last_mut()) {
            (false, Some(turn)) => turn.replies.push(m),
            (false, None) => turns.push(Turn {
                prompt: None,
                replies: vec![m],
            }),
            (true, _) => turns.push(Turn {
                prompt: Some(m),
                replies: Vec::new(),
            }),
        }
    }
    let total = turns.len();
    let start = match from {
        Some(k) => k.clamp(1, total.max(1)) - 1,
        None => total.saturating_sub(per_page),
    };
    let end = (start + per_page).min(total);
    let now = now_ms();
    if json {
        let shown: Vec<_> = turns[start..end]
            .iter()
            .enumerate()
            .map(|(i, t)| {
                json!({
                    "n": start + i + 1,
                    "at_ms": t.prompt.or(t.replies.first().copied()).map(|m| m.at_ms),
                    "prompt": t.prompt.map(|m| &m.text),
                    "reply": t.replies.iter().map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n\n"),
                })
            })
            .collect();
        println!(
            "{}",
            json!({
                "ref": format!("{}:{native_id}", harness.as_str()),
                "title": session.title,
                "cwd": session.cwd,
                "last_ms": session.last_ms,
                "total_turns": total,
                "turns": shown,
            })
        );
        return Ok(());
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}",
        match session.title.is_empty() {
            true => "(untitled)".to_owned(),
            false => one_line(&session.title, 120),
        }
    );
    let _ = write!(
        out,
        "{}:{native_id} · {} · last active {} ago",
        harness.as_str(),
        place(&ctx.agents, session.cwd.as_deref()),
        age(now - session.last_ms)
    );
    match total {
        0 => out.push_str(" · no messages\n"),
        _ => {
            let _ = writeln!(out, " · turns {}-{end} of {total}", start + 1);
        }
    }
    for (i, turn) in turns[start..end].iter().enumerate() {
        let at = turn
            .prompt
            .or(turn.replies.first().copied())
            .map(|m| m.at_ms);
        let _ = write!(out, "\n--- turn {}", start + i + 1);
        if let Some(at) = at {
            let _ = write!(out, " · {} ago", age(now - at));
        }
        out.push_str(" ---\n");
        if let Some(prompt) = turn.prompt {
            out.push_str("prompt:\n");
            indent(&mut out, &prompt.text);
        }
        if !turn.replies.is_empty() {
            out.push_str("reply:\n");
            for reply in &turn.replies {
                indent(&mut out, &reply.text);
            }
        }
    }
    if start > 0 {
        let _ = writeln!(
            out,
            "\n(earlier turns: --from {})",
            start.saturating_sub(per_page) + 1
        );
    }
    if end < total {
        let _ = writeln!(out, "\n(later turns: --from {})", end + 1);
    }
    print!("{out}");
    Ok(())
}

fn indent(out: &mut String, text: &str) {
    for line in text.trim_end().lines() {
        match line.is_empty() {
            true => out.push('\n'),
            false => {
                let _ = writeln!(out, "  {line}");
            }
        }
    }
}

/// `chasm agent resume <harness>:<id>`: continues a past session as ⌘K
/// does: Claude's in a new chasm session that resumes it, any other in a
/// terminal running the harness's own resume command.
pub fn resume(ctx: &mut Ctx<'_>, harness: Harness, native_id: &str) -> Result<()> {
    let hit = session(ctx, harness, native_id)?;
    let Some(cwd) = hit.cwd.as_deref() else {
        bail!("the history doesn't say where that session ran");
    };
    match hit.resume {
        HistoryResume::Claude { .. } if hit.harness != Harness::Claude => {
            bail!("chasm can't resume {} sessions", hit.harness.as_str())
        }
        HistoryResume::Claude { native_id } => {
            let created = match ctx.chasmd.act(Action::NewSession {
                parent: None,
                cwd: cwd.to_owned(),
                harness: Harness::Claude,
                resume: Some(native_id),
                fork: false,
                ask_approvals: false,
            })? {
                chasm_protocol::ActResult::Done { created, .. } => created,
                chasm_protocol::ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
            };
            let Some(Created::Session { session }) = created else {
                bail!(crate::unexpected("result", created));
            };
            ctx.refresh()?;
            println!(
                "resumed as {}; send it a prompt to continue",
                ctx.agent(session)?.address
            );
        }
        HistoryResume::Command { command } => {
            let resolved = crate::terminal::resolve_in(
                ctx.paths,
                None,
                PathBuf::from(cwd),
                Some(PathBuf::from(cwd)),
            )?;
            let name = format!("{} session", harness.display_name());
            match crate::terminal::place(ctx.paths, &resolved, &command, Some(&name), false)? {
                Ok(placed) => println!(
                    "resumed in terminal {} (tab {name:?} of {})",
                    placed.terminal, resolved.worktree.path
                ),
                Err(reason) => bail!(
                    "cannot open the terminal: {}",
                    crate::terminal::reason_text(&reason)
                ),
            }
        }
    }
    Ok(())
}
