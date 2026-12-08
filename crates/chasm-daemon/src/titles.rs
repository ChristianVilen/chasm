//! Generated titles (`titles.generate`): a short title a model gives a
//! session its agent named nothing, once its first turn has finished.
//!
//! A session's actor offers it ([`Engine::offer_title`]) when a turn of it
//! completed in the last [`RECENT`] and its agent gave it no title. One
//! thread takes offers in turn: it claims the session in `chasm.sqlite`
//! (`sessions.title_claimed`), so each is asked about at most once, unless
//! the user named it, a title was generated already, or it is a fork or a
//! handover, which are titled after the session they came from. It then
//! runs `claude -p` on the session's first prompt, in [`DIR`] under the
//! channel's data directory, with no tools, settings or MCP servers and
//! `--no-session-persistence`, so the call leaves no transcript for
//! History or search to find. The
//! answer, cleaned up ([`clean`]), is stored as `generated_title` and the
//! session republished; a call that fails or times out leaves the session
//! titled by its first prompt.
//!
//! [`CLAUDE_BIN_ENV`] doesn't apply: [`TITLE_BIN_ENV`] names the program
//! instead, and set empty turns generation off.
//!
//! [`Engine::offer_title`]: crate::session::Engine::offer_title
//! [`CLAUDE_BIN_ENV`]: crate::harness::claude::CLAUDE_BIN_ENV

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use chasm_catalog::proc::Run;
use chasm_model::{Harness, LiveState, TurnOutcome};
use rusqlite::{OptionalExtension, params};

use crate::Shared;

/// The program run instead of `claude` on `PATH`; empty, none is run.
pub const TITLE_BIN_ENV: &str = "CHASM_TITLE_BIN";

/// The directory the calls run in, under the channel's data directory.
pub const DIR: &str = "titles";

/// How long after a turn completed its session is still offered.
pub const RECENT: Duration = Duration::from_secs(10 * 60);

/// How long a call may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The most of the first prompt the model is shown: its start and its
/// end, where a question after a paste is.
const HEAD: usize = 3000;
const TAIL: usize = 1000;

/// The longest title kept, in characters.
const MAX_TITLE: usize = 80;

const INSTRUCTIONS: &str = "Write a title for a coding agent session that starts with \
the user's message below. Reply with the title only: 3 to 7 words, sentence case, \
no quotes, no trailing period. Name what the user wants, keeping names of files, \
commands and tools as written.";

/// Whether a session whose live state is `live` is one to offer at
/// `now_ms`: a turn of it completed lately and its agent named it nothing.
pub(crate) fn wanted(live: &LiveState, now_ms: i64) -> bool {
    live.title.is_none()
        && live.last_turn_end.as_ref().is_some_and(|end| {
            matches!(end.outcome, TurnOutcome::Completed {})
                && now_ms.saturating_sub(end.at_ms) < RECENT.as_millis() as i64
        })
}

/// Starts the thread that takes offers, and returns where they go.
pub(crate) fn spawn(shared: Weak<Shared>) -> Sender<String> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("chasmd-titles".into())
        .spawn(move || run(&shared, &rx));
    tx
}

fn run(shared: &Weak<Shared>, offers: &Receiver<String>) {
    while let Ok(session) = offers.recv() {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        match generate(&shared, &session) {
            Ok(Some(title)) => eprintln!("chasmd: session {session}: titled {title:?}"),
            Ok(None) => {}
            Err(e) => eprintln!("chasmd: session {session}: cannot generate a title: {e}"),
        }
    }
}

/// Generates and stores the title of `session` if it is to have one: the
/// title stored.
fn generate(shared: &Arc<Shared>, session: &str) -> Result<Option<String>, String> {
    let config = shared.settings.config();
    if !config.titles.generate {
        return Ok(None);
    }
    let driver = crate::harness::driver(Harness::Claude).map_err(|e| e.to_string())?;
    // The session's own account writes its title, if its profile can run
    // Claude.
    let profile = crate::profile::of_session(&shared.db(), &config, session)?;
    if profile.unavailable(Harness::Claude).is_some() {
        return Ok(None);
    }
    let env = crate::launch::agent_env(&profile, driver, None)?;
    let program = match std::env::var_os(TITLE_BIN_ENV) {
        Some(bin) if bin.is_empty() => return Ok(None),
        Some(bin) => crate::harness::find_bin("claude", Some(&bin), &env)?,
        None => crate::harness::find_bin("claude", None, &env)?,
    };
    let Some(prompt) = claim(&shared.db(), session).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let dir = shared.paths.data_dir.join(DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut args = argv(&config.titles.model);
    args.push(format!("<message>\n{}\n</message>", excerpt(&prompt)));
    let out = call(&program, &args, &env, &dir)?;
    let Some(title) = clean(&out) else {
        let shown: String = out.trim().chars().take(MAX_TITLE).collect();
        return Err(format!("unusable answer {shown:?}"));
    };
    let stored = shared
        .db()
        .execute(
            "UPDATE sessions SET generated_title = ?2 WHERE session_id = ?1",
            params![session, title],
        )
        .map_err(|e| e.to_string())?;
    if stored == 0 {
        return Ok(None);
    }
    shared.engine().control_changed(session);
    Ok(Some(title))
}

/// Claims `session` for a generation, unless it isn't to have one: the
/// text of its first prompt sent, without an agent's header. A session
/// whose first prompt has no text (only attachments, say) isn't claimed.
fn claim(db: &rusqlite::Connection, session: &str) -> rusqlite::Result<Option<String>> {
    let first: Option<String> = db
        .query_row(
            "SELECT text FROM prompts WHERE session_id = ?1 AND status = 'dispatched' \
             ORDER BY queued_at, seq LIMIT 1",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    let Some(text) = first
        .map(|t| chasm_model::without_agent_header(&t).trim().to_owned())
        .filter(|t| !t.is_empty())
    else {
        return Ok(None);
    };
    let claimed = db.execute(
        "UPDATE sessions SET title_claimed = 1 WHERE session_id = ?1 AND title_claimed = 0 \
         AND renamed IS NULL AND generated_title IS NULL \
         AND session_id NOT IN (SELECT session_id FROM session_forks) \
         AND session_id NOT IN (SELECT session_id FROM session_handovers)",
        [session],
    )?;
    Ok((claimed > 0).then_some(text))
}

/// The arguments of the call, after the program and before the message:
/// no tools, settings, hooks, MCP servers or slash commands, and no
/// session kept.
fn argv(model: &str) -> Vec<String> {
    [
        "-p",
        "--model",
        model,
        "--output-format",
        "text",
        "--no-session-persistence",
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--setting-sources",
        "",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--system-prompt",
        INSTRUCTIONS,
    ]
    .map(str::to_owned)
    .into()
}

/// The start and end of `text`, with what is left out between marked.
fn excerpt(text: &str) -> String {
    let n = text.chars().count();
    if n <= HEAD + TAIL {
        return text.to_owned();
    }
    let head: String = text.chars().take(HEAD).collect();
    let tail: String = text.chars().skip(n - TAIL).collect();
    format!("{head}\n[…]\n{tail}")
}

/// Runs `program` with `args` in `dir`: its stdout, if it succeeded
/// within [`TIMEOUT`]. Its process group is killed at the deadline, and
/// if this thread unwinds.
fn call(
    program: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
    dir: &Path,
) -> Result<String, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env)
        .current_dir(dir)
        .stdin(Stdio::null());
    // SAFETY: sigemptyset and sigprocmask are async-signal-safe. chasmd
    // blocks its stop signals for its signal thread; the call gets none
    // blocked, so the group's SIGTERM at the deadline reaches it.
    unsafe {
        command.pre_exec(|| {
            let mut none = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
    let mut run =
        Run::spawn(&mut command, 64 << 10).map_err(|e| format!("cannot start {program}: {e}"))?;
    match run.wait(TIMEOUT).map_err(|e| e.to_string())? {
        Some(status) if status.success() => Ok(String::from_utf8_lossy(&run.stdout).into_owned()),
        Some(status) => {
            let log = run.log();
            let last = log.text.lines().rev().find(|l| !l.trim().is_empty());
            Err(format!("{status}: {}", last.unwrap_or("").trim()))
        }
        None => Err(format!("no answer in {}s", TIMEOUT.as_secs())),
    }
}

/// A model's answer as a title: its first line that isn't an
/// introduction (one ending in `:`), with a heading mark, a `Title:`
/// label, wrapping quotes or emphasis and a trailing period gone,
/// whitespace collapsed, cut to [`MAX_TITLE`] characters at a word.
/// `None` for an answer with no such line, or one too long to be a title.
pub fn clean(answer: &str) -> Option<String> {
    let line = answer.lines().find_map(|line| {
        let line = unwrap(line.trim().trim_start_matches('#').trim());
        // `Title:`, `**Title:**` and the like.
        let emphasis = ['*', '_'];
        let line = ["Title:", "title:", "TITLE:"]
            .iter()
            .find_map(|p| line.trim_start_matches(emphasis).strip_prefix(p))
            .map_or(line, |rest| {
                unwrap(rest.trim_start_matches(emphasis).trim())
            });
        (!line.is_empty() && !line.ends_with(':')).then_some(line)
    })?;
    let line = unwrap(line.strip_suffix('.').unwrap_or(line).trim());
    let title = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.split(' ').count() > 15 {
        return None;
    }
    Some(chasm_model::shorten(&title, MAX_TITLE))
}

/// `text` without the quotes or emphasis around all of it.
fn unwrap(mut text: &str) -> &str {
    const PAIRS: [(&str, &str); 9] = [
        ("**", "**"),
        ("__", "__"),
        ("*", "*"),
        ("\"", "\""),
        ("'", "'"),
        ("`", "`"),
        ("“", "”"),
        ("‘", "’"),
        ("«", "»"),
    ];
    while let Some(inner) = PAIRS.iter().find_map(|(open, close)| {
        (text.len() >= open.len() + close.len())
            .then(|| text.strip_prefix(open)?.strip_suffix(close))
            .flatten()
            // `'a' and 'b'` isn't one quote.
            .filter(|inner| !inner.contains(close))
    }) {
        text = inner.trim();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{RunSeq, TurnEnd, TurnId};

    #[test]
    fn an_answer_is_cleaned_to_a_title() {
        assert_eq!(
            clean("Fix mbx install build\n").as_deref(),
            Some("Fix mbx install build")
        );
        assert_eq!(
            clean("\n\"Speed up just install with mbx.\"\n").as_deref(),
            Some("Speed up just install with mbx")
        );
        assert_eq!(
            clean("Title: **Debug  reconnect test**").as_deref(),
            Some("Debug reconnect test")
        );
        assert_eq!(
            clean("# “Add rename to sessions”").as_deref(),
            Some("Add rename to sessions")
        );
        assert_eq!(
            clean("Sure, here is a title:\n\n**Fix the `cargo test` hang**").as_deref(),
            Some("Fix the `cargo test` hang")
        );
        assert_eq!(
            clean("**Title:** Rename 'a' and 'b'").as_deref(),
            Some("Rename 'a' and 'b'")
        );
        assert_eq!(
            clean("`chasm ctl` flags").as_deref(),
            Some("`chasm ctl` flags")
        );
        assert_eq!(clean("  \n "), None);
        assert_eq!(clean("\"\""), None);
        let rambling = "I would suggest a title like this one for the session, which is about \
                        fixing the build";
        assert_eq!(clean(rambling), None);
    }

    #[test]
    fn a_long_prompt_is_shown_by_its_start_and_end() {
        let text = format!("{}{}", "a".repeat(5000), "why?");
        let shown = excerpt(&text);
        assert!(shown.starts_with(&"a".repeat(HEAD)));
        assert!(shown.ends_with("why?"));
        assert!(shown.contains("[…]"));
        assert_eq!(excerpt("short"), "short");
    }

    #[test]
    fn the_call_keeps_no_session_and_has_no_tools_or_settings() {
        let args = argv("haiku");
        assert_eq!(args[..3], ["-p", "--model", "haiku"]);
        assert!(args.iter().any(|a| a == "--no-session-persistence"));
        let value = |flag: &str| &args[args.iter().position(|a| a == flag).unwrap() + 1];
        assert_eq!(value("--tools"), "");
        assert_eq!(value("--setting-sources"), "");
        assert_eq!(value("--system-prompt"), INSTRUCTIONS);
    }

    #[test]
    fn a_session_is_wanted_after_a_recent_completed_turn_without_a_title() {
        let now = 1_000_000_000;
        let ended = |outcome, at_ms| LiveState {
            last_turn_end: Some(TurnEnd {
                turn: TurnId {
                    run: RunSeq(1),
                    n: 1,
                },
                outcome,
                since_ms: 0,
                at_ms,
            }),
            ..LiveState::default()
        };
        assert!(!wanted(&LiveState::default(), now));
        assert!(wanted(&ended(TurnOutcome::Completed {}, now - 1000), now));
        assert!(!wanted(
            &ended(TurnOutcome::Interrupted {}, now - 1000),
            now
        ));
        let old = now - RECENT.as_millis() as i64 - 1;
        assert!(!wanted(&ended(TurnOutcome::Completed {}, old), now));
        let mut named = ended(TurnOutcome::Completed {}, now);
        named.title = Some("Claude's own".into());
        assert!(!wanted(&named, now));
    }
}
