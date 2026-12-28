//! `chasm history`: searches every harness's past sessions and lists them a
//! page at a time, both as the app's History does, and shows one's
//! conversation, paged by turns.
//!
//! A session chasm runs is named by its agent address; any other by
//! `<harness>:<native-id>`. Conversations come from chasmd's history index,
//! whose search matches prompts and replies but not tool calls.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use chasm_core::channel::ChannelPaths;
use chasm_model::{Harness, Notice, envelope};
use chasm_protocol::{
    Action, Created, FetchBody, FetchError, FetchReq, HistoryCursor, HistoryFilter, HistoryHit,
    HistoryMessage, HistoryOrder, SessionRole,
};
use clap::{Args, Subcommand};
use serde_json::json;

use crate::agent::address::{Agents, handle};
use crate::agent::digest::{age, one_line};
use crate::agent::{Ctx, rejection};
use crate::fold::{self, Beat, Entry};
use chasm_core::clock::now_ms;

#[derive(Args)]
pub struct HistoryCmd {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find past sessions of every harness by the words in their titles,
    /// directories and messages, best match first; one per line: its ref,
    /// age, place, title and the matching message.
    ///
    /// Rare words count for more than common ones, and words in the title,
    /// in a prompt or near each other for more than words in passing. A
    /// session missing a word is still listed when the rest match well,
    /// with the words it lacks, so half-remembered words are fine. Words
    /// match written together or apart: `browser mcp` finds `browsermcp`
    /// and the other way round.
    Search {
        /// Words to find, in any order; the last matches as a prefix
        #[arg(required = true)]
        words: Vec<String>,
        #[arg(long, default_value_t = 10)]
        limit: u32,
        /// One JSON object per hit
        #[arg(long)]
        json: bool,
    },
    /// List past sessions of every harness a page at a time, as the app's
    /// History does: every session, most recently active first, or those
    /// that match the words as in `search`, best match first
    List {
        /// Words to find, in any order; the last matches as a prefix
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
    /// the latest by default. Tool calls aren't shown. Runs of heartbeat
    /// wakes fold into one entry, and the earlier conversation chasm gave
    /// an agent that started afresh into one line; turn numbers count
    /// every turn either way
    Show {
        /// An agent address or a `<harness>:<id>` ref from `search`
        #[arg(value_name = "REF")]
        reference: String,
        /// Turns per page: 10 by default, every turn with --index
        #[arg(long)]
        turns: Option<usize>,
        /// Start at this turn, counting from 1, instead of showing the
        /// latest
        #[arg(long)]
        from: Option<usize>,
        /// One line per turn: its number, age, the start of its prompt
        /// and reply, and the reply's size
        #[arg(long, conflicts_with = "json")]
        index: bool,
        /// Show each heartbeat wake as its own turn
        #[arg(long)]
        heartbeats: bool,
        /// Show the earlier conversation in full
        #[arg(long)]
        full: bool,
        /// Every turn in full, heartbeat wakes and earlier conversations
        /// marked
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
            index,
            heartbeats,
            full,
            json,
        } => {
            let view = match (json, index) {
                (true, _) => View::Json,
                (_, true) => View::Index,
                _ => View::Text,
            };
            let show = Show {
                per_page: turns,
                from,
                view,
                heartbeats,
                full,
            };
            show_session(&mut ctx, &reference, &show)
        }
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
fn place(agents: &Agents, cwd: Option<&str>, home: Option<&Path>) -> String {
    let Some(cwd) = cwd else {
        return "?".to_owned();
    };
    if let Some(w) = agents.worktree_holding(Path::new(cwd)) {
        let project = agents.projects.get(&w.project).map_or("?", String::as_str);
        let name = handle(&w.path).unwrap_or(&w.path);
        return match project == name {
            true => project.to_owned(),
            false => format!("{project}:{name}"),
        };
    }
    chasm_core::new_project::tilde(Path::new(cwd), home)
}

fn parse_harness(s: &str) -> Result<Harness, String> {
    Harness::parse(&s.to_lowercase()).ok_or_else(|| format!("no harness {s:?}"))
}

/// `cursor` as `list` prints it: `<last_ms>:<id>`, and `:<score>` in a
/// listing by best match.
fn cursor_text(cursor: &HistoryCursor) -> String {
    let score = cursor.score.map(|s| format!(":{s}")).unwrap_or_default();
    format!("{}:{}{score}", cursor.last_ms, cursor.id)
}

/// A cursor from its [`cursor_text`].
fn parse_cursor(s: &str) -> Result<HistoryCursor> {
    let parts: Option<Vec<i64>> = s.split(':').map(|n| n.parse().ok()).collect();
    let (last_ms, id, score) = parts
        .and_then(|parts| match parts[..] {
            [last_ms, id] => Some((last_ms, id, None)),
            [last_ms, id, score] => Some((last_ms, id, Some(score))),
            _ => None,
        })
        .ok_or_else(|| anyhow!("--after takes the `next` a page printed, not {s:?}"))?;
    Ok(HistoryCursor {
        last_ms,
        id,
        mentioning: false,
        score,
    })
}

fn list(
    ctx: &mut Ctx<'_>,
    query: &str,
    filter: HistoryFilter,
    after: Option<HistoryCursor>,
    limit: u32,
    json: bool,
) -> Result<()> {
    let (hits, next, indexing) = browse(ctx, query, filter, after, limit)?;
    print_hits(ctx, &hits, json)?;
    let next = next.as_ref().map(cursor_text);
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

/// A page of what the app's History lists, best match first.
fn browse(
    ctx: &mut Ctx<'_>,
    query: &str,
    filter: HistoryFilter,
    after: Option<HistoryCursor>,
    limit: u32,
) -> Result<(Vec<HistoryHit>, Option<HistoryCursor>, bool)> {
    match ctx.chasmd.fetch(FetchReq::BrowseHistory {
        query: query.to_owned(),
        filter,
        after,
        limit,
        order: HistoryOrder::Best,
    })? {
        Ok(FetchBody::BrowseHistory {
            hits,
            next,
            indexing,
        }) => Ok((hits, next, indexing)),
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(FetchError::Internal { message }) => bail!("listing failed: {message}"),
        Err(e) => bail!("listing failed: {e:?}"),
    }
}

fn search(ctx: &mut Ctx<'_>, query: &str, limit: u32, json: bool) -> Result<()> {
    let (hits, _, indexing) = browse(ctx, query, HistoryFilter::default(), None, limit)?;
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
    let home = chasm_core::os::home_dir();
    let home = home.as_deref();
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
            place(&ctx.agents, hit.cwd.as_deref(), home),
            match hit.title.is_empty() {
                true => "(untitled)".to_owned(),
                false => one_line(&hit.title, 80),
            }
        );
        if let Some(snippet) = &hit.snippet {
            let who = if snippet.user { "you" } else { "agent" };
            let _ = write!(line, "  · {who}: {}", one_line(&snippet.text, 120));
        }
        if !hit.missing.is_empty() {
            let _ = write!(line, "  · without: {}", hit.missing.join(", "));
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
            until: None,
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
        .filter(|m| m.tool.is_none() && (m.notice.is_none() || moved(m).is_some()))
        .collect())
}

/// The harness and native session ID `reference` names: a history ref, or
/// an agent, by the session its latest run opened.
fn native(ctx: &mut Ctx<'_>, reference: &str) -> Result<(Harness, String)> {
    if let Some((harness, id)) = history_ref(reference) {
        return Ok((harness, id.to_owned()));
    }
    let agent = ctx.resolve(reference)?;
    if agent.summary.role == (SessionRole::AutomationRun {}) {
        bail!(
            "that is the chat of an automation's run, which isn't in the history; \
             `chasm agent read {}` shows it",
            agent.id()
        );
    }
    let live = ctx.live(agent.id())?;
    match live.state.provider_session {
        Some(id) => Ok((agent.summary.harness, id)),
        None => bail!("{} has no transcript yet", agent.address),
    }
}

struct Turn<'a> {
    prompt: Option<&'a HistoryMessage>,
    replies: Vec<&'a HistoryMessage>,
    /// The session's moves to other worktrees after it.
    moves: Vec<String>,
}

/// What `m` says of a move to another worktree, if it is the note of one.
fn moved(m: &HistoryMessage) -> Option<String> {
    match m.notice.as_ref()? {
        Notice::Moved {
            from, to, changes, ..
        } => Some(chasm_model::moved_text(from, to, *changes)),
        _ => None,
    }
}

impl Turn<'_> {
    fn at_ms(&self) -> Option<i64> {
        self.prompt
            .or(self.replies.first().copied())
            .map(|m| m.at_ms)
    }

    fn reply(&self) -> String {
        (self.replies.iter())
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// What chasm wrapped a prompt's text in.
#[derive(Default)]
struct Wrapping<'a> {
    /// The earlier conversation it opens with, tags included.
    earlier: Option<&'a str>,
    /// The prompt after it.
    typed: &'a str,
    /// The heartbeat whose wake it is.
    beat: Option<Beat>,
}

fn wrapping(text: &str) -> Wrapping<'_> {
    let (earlier, typed) = match envelope::split_earlier(text) {
        Some((block, rest)) => (Some(block), rest),
        None => (None, text),
    };
    let beat = envelope::parse_heartbeat(typed).map(|w| Beat {
        name: w.name,
        key: w.key,
        run: w.run,
    });
    Wrapping {
        earlier,
        typed,
        beat,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Text,
    Index,
    Json,
}

struct Show {
    per_page: Option<usize>,
    from: Option<usize>,
    view: View,
    heartbeats: bool,
    full: bool,
}

/// The turns of `messages`, oldest first. A prompt starts a turn.
fn turns(messages: &[HistoryMessage]) -> Vec<Turn<'_>> {
    let mut turns: Vec<Turn<'_>> = Vec::new();
    for m in messages {
        if m.user || turns.is_empty() {
            turns.push(Turn {
                prompt: Some(m).filter(|m| m.user),
                replies: Vec::new(),
                moves: Vec::new(),
            });
        }
        let turn = turns.last_mut().expect("one was just added");
        match moved(m) {
            Some(moved) => turn.moves.push(moved),
            None if !m.user => turn.replies.push(m),
            None => {}
        }
    }
    turns
}

/// The turns a page shows, `start..end` of `total`: `per_page` from
/// `from`, else the latest; an index shows every turn unless told.
fn page(total: usize, show: &Show) -> (usize, usize) {
    let per_page = match (show.per_page, show.view) {
        (Some(n), _) => n.max(1),
        (None, View::Index) => total.max(1),
        (None, _) => 10,
    };
    let start = match show.from {
        Some(k) => k.clamp(1, total.max(1)) - 1,
        None => total.saturating_sub(per_page),
    };
    (start, (start + per_page).min(total))
}

fn show_session(ctx: &mut Ctx<'_>, reference: &str, show: &Show) -> Result<()> {
    let (harness, native_id) = native(ctx, reference)?;
    let session = session(ctx, harness, &native_id)?;
    let messages = messages(ctx, harness, &native_id)?;
    let turns = turns(&messages);
    let (start, end) = page(turns.len(), show);
    let now = now_ms();
    if show.view == View::Json {
        let shown: Vec<_> = (start..end).map(|i| turn_json(i + 1, &turns[i])).collect();
        println!(
            "{}",
            json!({
                "ref": format!("{}:{native_id}", harness.as_str()),
                "title": session.title,
                "cwd": session.cwd,
                "last_ms": session.last_ms,
                "total_turns": turns.len(),
                "turns": shown,
            })
        );
        return Ok(());
    }
    let home = chasm_core::os::home_dir();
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
        place(&ctx.agents, session.cwd.as_deref(), home.as_deref()),
        age(now - session.last_ms)
    );
    match turns.len() {
        0 => out.push_str(" · no messages\n"),
        total => {
            let _ = writeln!(out, " · turns {}-{end} of {total}", start + 1);
        }
    }
    let latest = end == turns.len();
    out.push_str(&page_text(&turns[start..end], start, latest, show, now));
    let per_page = end - start;
    if start > 0 {
        let _ = writeln!(
            out,
            "\n(earlier turns: --from {})",
            start.saturating_sub(per_page) + 1
        );
    }
    if end < turns.len() {
        let _ = writeln!(out, "\n(later turns: --from {})", end + 1);
    }
    print!("{out}");
    Ok(())
}

/// A turn as `--json` prints it: in full, with what chasm wrapped its
/// prompt in marked.
fn turn_json(n: usize, turn: &Turn<'_>) -> serde_json::Value {
    let wrap = turn.prompt.map(|p| wrapping(&p.text)).unwrap_or_default();
    let mut out = json!({
        "n": n,
        "at_ms": turn.at_ms(),
        "prompt": turn.prompt.map(|m| &m.text),
        "reply": turn.reply(),
    });
    if let Some(beat) = &wrap.beat {
        out["heartbeat"] = json!({ "name": beat.name, "key": beat.key, "run": beat.run });
    }
    if wrap.earlier.is_some() {
        out["earlier_conversation"] = true.into();
    }
    if !turn.moves.is_empty() {
        out["moves"] = json!(turn.moves);
    }
    out
}

/// The text of `turns`, the first numbered `start + 1`: in full, or one
/// line each for an index. When they end with the session's `latest`
/// turn, a page shows that one in full even if a heartbeat woke it.
fn page_text(turns: &[Turn<'_>], start: usize, latest: bool, show: &Show, now: i64) -> String {
    let wraps: Vec<Wrapping<'_>> = (turns.iter())
        .map(|t| t.prompt.map(|p| wrapping(&p.text)).unwrap_or_default())
        .collect();
    let mut beats: Vec<Option<Beat>> = wraps.iter().map(|w| w.beat.clone()).collect();
    if latest
        && show.view == View::Text
        && let Some(last) = beats.last_mut()
    {
        *last = None;
    }
    let ago = |at: Option<i64>| at.map_or("?".to_owned(), |at| format!("{} ago", age(now - at)));
    let mut out = String::new();
    let mut folded = false;
    if show.view == View::Index {
        out.push('\n');
    }
    for entry in fold::entries(&beats, !show.heartbeats) {
        match entry {
            Entry::Beats(run) => {
                folded |= run.len() > 1;
                let last = &turns[run.end - 1];
                let label = fold::label(
                    beats[run.start].as_ref().expect("a run of wakes"),
                    beats[run.end - 1].as_ref().expect("a run of wakes"),
                );
                let numbers = match run.len() {
                    1 => format!("{}", start + run.start + 1),
                    _ => format!("{}-{}", start + run.start + 1, start + run.end),
                };
                let reply = last.reply();
                if show.view == View::Index {
                    let _ = writeln!(
                        out,
                        "{numbers:>5}  {:>8}  {label} → {}",
                        ago(last.at_ms()),
                        summary(&reply)
                    );
                    continue;
                }
                let turns_word = if run.len() == 1 { "turn" } else { "turns" };
                let _ = writeln!(
                    out,
                    "\n--- {turns_word} {numbers} · {label} · {} ---",
                    ago(last.at_ms())
                );
                let _ = writeln!(out, "latest reply: {}", one_line(&reply, 160));
            }
            Entry::Turn(i) => {
                let (turn, wrap, n) = (&turns[i], &wraps[i], start + i + 1);
                if show.view == View::Index {
                    let prompt = match (turn.prompt, wrap.earlier) {
                        (None, _) => "(no prompt)".to_owned(),
                        (Some(_), Some(_)) if wrap.typed.trim().is_empty() => {
                            "[earlier conversation]".to_owned()
                        }
                        (Some(_), Some(_)) => {
                            format!("[earlier conversation] \"{}\"", one_line(wrap.typed, 60))
                        }
                        (Some(_), None) => format!("\"{}\"", one_line(wrap.typed, 60)),
                    };
                    let _ = writeln!(
                        out,
                        "{n:>5}  {:>8}  {prompt} → {}",
                        ago(turn.at_ms()),
                        summary(&turn.reply())
                    );
                    continue;
                }
                let _ = writeln!(out, "\n--- turn {n} · {} ---", ago(turn.at_ms()));
                if let Some(prompt) = turn.prompt {
                    out.push_str("prompt:\n");
                    match wrap.earlier {
                        Some(block) if !show.full => {
                            let _ = writeln!(
                                out,
                                "  [earlier conversation chasm gave the agent: {}; --full shows it]",
                                fold::chars(block.chars().count())
                            );
                            indent(&mut out, wrap.typed);
                        }
                        _ => indent(&mut out, &prompt.text),
                    }
                }
                if !turn.replies.is_empty() {
                    out.push_str("reply:\n");
                    for reply in &turn.replies {
                        indent(&mut out, &reply.text);
                    }
                }
                for moved in &turn.moves {
                    let _ = writeln!(out, "\n{moved}");
                }
            }
        }
    }
    if folded {
        out.push_str("\n(runs of heartbeat wakes are folded: --heartbeats shows each)\n");
    }
    out
}

/// A reply as an index shows it: its start and size.
fn summary(reply: &str) -> String {
    match reply.trim().is_empty() {
        true => "(no reply)".to_owned(),
        false => format!(
            "\"{}\" ({})",
            one_line(reply, 80),
            fold::chars(reply.chars().count())
        ),
    }
}

fn indent(out: &mut String, text: &str) {
    crate::fmt::indent(out, text);
}

/// `chasm agent resume <harness>:<id>`: continues a past session as ⌘K
/// does: in a new chasm session that resumes it, which shows the
/// conversation so far.
pub fn resume(ctx: &mut Ctx<'_>, harness: Harness, native_id: &str) -> Result<()> {
    let hit = session(ctx, harness, native_id)?;
    let Some(cwd) = hit.cwd.as_deref() else {
        bail!("the history doesn't say where that session ran");
    };
    let created = match ctx.chasmd.act(Action::NewSession {
        parent: None,
        cwd: cwd.to_owned(),
        harness: hit.harness,
        resume: Some(hit.native_id),
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{ProjectId, ProjectKind, ProjectRow, Row, WorktreeRow};

    use super::*;

    fn project_rows(id: &str, name: &str, path: &str, kind: ProjectKind) -> [Row; 2] {
        let project = ProjectId(id.into());
        [
            Row::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                id: project.clone(),
                name: name.into(),
                renamed: None,
                root: path.into(),
                kind,
                common_git_dir: kind.is_git().then(|| format!("{path}/.git")),
                last_harness: None,
                profile: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            Row::Worktree(WorktreeRow {
                project,
                path: path.into(),
                branch: None,
                head: None,
                main: true,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
                upstream: None,
            }),
        ]
    }

    fn message(id: i64, user: bool, text: &str) -> HistoryMessage {
        HistoryMessage {
            id,
            user,
            at_ms: 0,
            text: text.into(),
            tool: None,
            notice: None,
        }
    }

    /// A rewound session's first prompt carries the earlier conversation,
    /// then three wakes of one heartbeat, a prompt, and a last wake.
    fn session_messages() -> Vec<HistoryMessage> {
        let wake = |run| {
            envelope::heartbeat_text(
                Some("ci"),
                "ci",
                &format!("run {run}, every 10m"),
                "Check CI.",
            )
        };
        let earlier = format!(
            "{}\nUser: earlier words\n\n{}\n\nGo on.",
            envelope::EARLIER_OPEN,
            envelope::EARLIER_CLOSE
        );
        let texts = [
            (true, earlier),
            (false, "Going on.".to_owned()),
            (true, wake(1)),
            (false, "Still red.".to_owned()),
            (true, wake(2)),
            (false, "Still red.".to_owned()),
            (true, wake(3)),
            (false, "Green now.\nDetails.".to_owned()),
            (true, "Ship it".to_owned()),
            (false, "Shipped.".to_owned()),
            (true, wake(4)),
            (false, "Red again.".to_owned()),
        ];
        (texts.into_iter().enumerate())
            .map(|(i, (user, text))| message(i as i64, user, &text))
            .collect()
    }

    fn shown(view: View, per_page: Option<usize>, from: Option<usize>) -> Show {
        Show {
            per_page,
            from,
            view,
            heartbeats: false,
            full: false,
        }
    }

    /// Wakes of one heartbeat fold into one entry and the earlier
    /// conversation into one line, numbered as every turn counts.
    #[test]
    fn a_page_folds_heartbeat_wakes_and_the_earlier_conversation() {
        let messages = session_messages();
        let turns = turns(&messages);
        assert_eq!(turns.len(), 6);
        let show = shown(View::Text, None, None);
        let (start, end) = page(turns.len(), &show);
        let out = page_text(&turns[start..end], start, end == turns.len(), &show, 0);
        assert_eq!(
            out,
            "\n--- turn 1 · 0s ago ---\nprompt:\n  \
             [earlier conversation chasm gave the agent: 67 chars; --full shows it]\n  \
             Go on.\nreply:\n  Going on.\n\
             \n--- turns 2-4 · heartbeat \"ci\" runs 1-3 · 0s ago ---\n\
             latest reply: Green now.…\n\
             \n--- turn 5 · 0s ago ---\nprompt:\n  Ship it\nreply:\n  Shipped.\n\
             \n--- turn 6 · 0s ago ---\nprompt:\n  Heartbeat \"ci\" (run 4, every 10m):\n  \
             Check CI.\n  \
             (Remove it with `chasm agent heartbeat rm ci` when it has served its purpose.)\n\
             reply:\n  Red again.\n\
             \n(runs of heartbeat wakes are folded: --heartbeats shows each)\n"
        );
        let full = Show {
            heartbeats: true,
            full: true,
            ..show
        };
        let out = page_text(&turns, 0, true, &full, 0);
        assert!(out.contains("User: earlier words"), "{out}");
        assert_eq!(out.matches("--- turn ").count(), 6, "{out}");
        assert!(!out.contains("folded"), "{out}");
    }

    /// A page from turn 3 numbers its turns as the whole session does, and
    /// folds only the wakes it holds.
    #[test]
    fn a_later_page_keeps_the_session_s_turn_numbers() {
        let messages = session_messages();
        let turns = turns(&messages);
        let show = shown(View::Text, Some(2), Some(3));
        let (start, end) = page(turns.len(), &show);
        assert_eq!((start, end), (2, 4));
        let out = page_text(&turns[start..end], start, end == turns.len(), &show, 0);
        assert!(
            out.starts_with("\n--- turns 3-4 · heartbeat \"ci\" runs 2-3 · 0s ago ---\n"),
            "{out}"
        );
    }

    #[test]
    fn an_index_is_one_line_per_turn_or_run_of_wakes() {
        let messages = session_messages();
        let turns = turns(&messages);
        let show = shown(View::Index, None, None);
        let (start, end) = page(turns.len(), &show);
        assert_eq!((start, end), (0, 6), "an index shows every turn");
        let out = page_text(&turns[start..end], start, end == turns.len(), &show, 0);
        assert_eq!(
            out,
            "\n    1    0s ago  [earlier conversation] \"Go on.\" → \"Going on.\" (9 chars)\n  \
             2-4    0s ago  heartbeat \"ci\" runs 1-3 → \"Green now.…\" (19 chars)\n    \
             5    0s ago  \"Ship it\" → \"Shipped.\" (8 chars)\n    \
             6    0s ago  heartbeat \"ci\" run 4 → \"Red again.\" (10 chars)\n\
             \n(runs of heartbeat wakes are folded: --heartbeats shows each)\n"
        );
    }

    /// JSON keeps every prompt whole and marks the wakes and the earlier
    /// conversation.
    #[test]
    fn json_marks_heartbeat_wakes_and_the_earlier_conversation() {
        let messages = session_messages();
        let turns = turns(&messages);
        let first = turn_json(1, &turns[0]);
        assert_eq!(first["earlier_conversation"], true);
        assert!(first["prompt"].as_str().unwrap().contains("earlier words"));
        assert!(first.get("heartbeat").is_none());
        let wake = turn_json(3, &turns[2]);
        assert_eq!(wake["n"], 3);
        assert_eq!(
            wake["heartbeat"],
            json!({ "name": "ci", "key": "ci", "run": 2 })
        );
        assert!(wake["prompt"].as_str().unwrap().contains("Check CI."));
        assert!(wake.get("earlier_conversation").is_none());
    }

    #[test]
    fn history_places_use_exact_folder_roots_and_the_deepest_git_worktree() {
        let rows = [
            project_rows("home", "Home", "/home/user", ProjectKind::Home),
            project_rows("notes", "notes", "/home/user/notes", ProjectKind::Folder),
            project_rows("outer", "outer", "/code/outer", ProjectKind::Git),
            project_rows("inner", "inner", "/code/outer/nested", ProjectKind::Git),
        ]
        .concat();
        let agents = Agents::of(&rows);
        let label = |cwd| place(&agents, Some(cwd), Some(Path::new("/home/user")));

        assert_eq!(label("/home/user"), "Home:user");
        assert_eq!(label("/home/user/notes"), "notes");
        assert_eq!(label("/home/user/notes/child"), "~/notes/child");
        assert_eq!(label("/code/outer/src"), "outer");
        assert_eq!(label("/code/outer/nested/src"), "inner:nested");
    }
}
