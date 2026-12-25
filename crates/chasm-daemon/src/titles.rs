//! Generated titles (`titles.generate`) for sessions their agents left unnamed.
//!
//! Each actor offers its session once ([`Engine::offer_title`]), as soon
//! as a prompt chasm sent starts a turn
//! ([`HarnessDriver::title_during_turn`]), or once a turn ended or its
//! run cut it short. An older session is offered when next loaded. A single worker claims sessions in
//! `chasm.sqlite` (`sessions.title_claimed`). It skips sessions already
//! named by the user or a model, forks, handovers, imports and side chats.
//! It then asks `titles.harness` ([`asker`]) once about the session's first prompt
//! with the session profile's environment, in [`DIR`] under the channel's
//! data directory, with no tools, hooks or MCP servers and no session
//! kept, so the call leaves no transcript for History or search to find:
//! `claude -p` loads Claude's user settings, as they hold the login of an
//! account signed in through an `apiKeyHelper` or a gateway's `env`;
//! `codex exec` reads only its login ([`chasm_codex::launch::exec_args`]);
//! `pi -p` reads its settings and logins but loads no extensions
//! ([`chasm_pi::launch::print_args`]).
//! The answer, cleaned
//! up ([`clean`]), is stored as `generated_title` and the session
//! republished. A call that fails or times out is logged as a warning and
//! releases its claim, so the session is offered again by its next actor;
//! until then it is titled by its first prompt. Claims no generation holds
//! are released when the thread starts.
//!
//! The harnesses' own `CHASM_*_BIN` don't apply: [`TITLE_BIN_ENV`] names
//! the program instead, and set empty turns generation off.
//!
//! [`Engine::offer_title`]: crate::session::Engine::offer_title

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use chasm_catalog::proc::Run;
use chasm_model::{Harness, LiveState, RunState, TurnState};
use rusqlite::{OptionalExtension, params};

use crate::Shared;
use crate::harness::HarnessDriver;

/// The program run instead of `claude`, `codex` or `pi` on `PATH`; empty, none
/// is run.
pub const TITLE_BIN_ENV: &str = "CHASM_TITLE_BIN";

/// The directory the calls run in, under the channel's data directory.
pub const DIR: &str = "titles";

/// How long a call may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The most of the first prompt the model is shown: its start and its
/// end, where a question after a paste is.
const HEAD: usize = 3000;
const TAIL: usize = 1000;

/// The longest title kept, in characters.
const MAX_TITLE: usize = 80;

/// The most of a failed call's output a warning quotes, in characters.
const MAX_REASON: usize = 200;

const INSTRUCTIONS: &str = "Write a title for a coding agent session that starts with \
the user's message below. Reply with the title only: 3 to 7 words, sentence case, \
no quotes, no trailing period. Name what the user wants, keeping names of files, \
commands and tools as written.";

/// Whether to offer a title now: the agent named the session nothing,
/// and a prompt chasm sent runs a turn ([`HarnessDriver::title_during_turn`]),
/// or a turn ended or was cut short by its run's end.
pub(crate) fn wanted(live: &LiveState, driver: &dyn HarnessDriver) -> bool {
    if live.title.is_some() {
        return false;
    }
    match &live.turn {
        TurnState::Running { cause, .. } => driver.title_during_turn(cause),
        TurnState::Idle {} => {
            live.last_turn_end.is_some()
                || (live.last_turn.is_some() && matches!(live.run, RunState::Ended { .. }))
        }
    }
}

/// Starts the thread that takes the offers sent to `rx`.
pub(crate) fn spawn(shared: Weak<Shared>, rx: Receiver<String>) {
    let _ = thread::Builder::new()
        .name("chasmd-titles".into())
        .spawn(move || run(&shared, &rx));
}

fn run(shared: &Weak<Shared>, offers: &Receiver<String>) {
    if let Some(shared) = shared.upgrade()
        && let Err(e) = release_stale(&shared.db())
    {
        eprintln!("chasmd: warning: cannot release unfinished title claims: {e}");
    }
    while let Ok(session) = offers.recv() {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        match generate(&shared, &session) {
            Ok(Some(title)) => eprintln!("chasmd: session {session}: titled {title:?}"),
            Ok(None) => {}
            Err(e) => {
                eprintln!("chasmd: warning: session {session}: cannot generate a title: {e}");
                if let Err(e) = release(&shared.db(), &session) {
                    eprintln!(
                        "chasmd: warning: session {session}: cannot release its title claim: {e}"
                    );
                }
            }
        }
    }
}

/// Generates and stores the title of `session` if it is to have one: the
/// title stored. An error is returned only after the session was claimed.
fn generate(shared: &Arc<Shared>, session: &str) -> Result<Option<String>, String> {
    let config = shared.settings.config();
    if !config.titles.generate {
        return Ok(None);
    }
    let bin = std::env::var_os(TITLE_BIN_ENV);
    if bin.as_ref().is_some_and(|b| b.is_empty()) {
        return Ok(None);
    }
    // The session's own account writes its title, if its profile can run
    // the harness.
    let titles = &config.titles;
    let Ok(profile) = crate::profile::of_session(&shared.db(), &config, session).inspect_err(|e| {
        eprintln!("chasmd: warning: session {session}: no profile to title it with: {e}")
    }) else {
        return Ok(None);
    };
    if let Some(harness) = titles.harness
        && profile.unavailable(harness).is_some()
    {
        return Ok(None);
    }
    let Some(prompt) = claim(&shared.db(), session).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let asker = asker(
        titles,
        &profile,
        |_| bin.clone(),
        |h| crate::launch::agent_env(&profile, crate::harness::driver(h), None),
    )?;
    let prompt = chasm_model::with_session_titles(&prompt, |id| mentioned_title(shared, id));
    let message = format!("<message>\n{}\n</message>", excerpt(&prompt));
    let model = titles.model(asker.harness);
    let args = match asker.harness {
        Harness::Codex => {
            chasm_codex::launch::exec_args(model, &format!("{INSTRUCTIONS}\n\n{message}"))
        }
        Harness::Pi => chasm_pi::launch::print_args(model, INSTRUCTIONS, &message),
        _ => {
            let mut args = argv(model.unwrap_or(chasm_config::Titles::CLAUDE_MODEL));
            args.push(message);
            args
        }
    };
    let dir = shared.paths.data_dir.join(DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let out = call(&asker.program, &args, &asker.env, &dir)?;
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

/// The title session `id`, mentioned in a prompt to title, shows, with
/// the sessions it mentions named by their IDs.
fn mentioned_title(shared: &Shared, id: chasm_model::SessionId) -> Option<String> {
    let id = id.to_string();
    let live = shared.engine().live(&id).ok()?;
    let title = crate::command::shown_title(&shared.db(), &id, &live)?;
    Some(chasm_model::with_session_titles(&title, |_| None))
}

/// The agent a title or a branch name is asked of, ready to run.
pub(crate) struct Asker {
    pub harness: Harness,
    pub program: String,
    pub env: std::collections::BTreeMap<String, String>,
}

/// The agent `titles.harness` names, else the first of
/// [`chasm_config::Titles::HARNESSES`] that `profile` can run and that is
/// installed: its program is `bin(harness)` if set, else the first on the
/// `PATH` of its environment, `env(harness)`. The error gives each agent's
/// reason.
pub(crate) fn asker(
    titles: &chasm_config::Titles,
    profile: &crate::profile::Profile,
    bin: impl Fn(Harness) -> Option<std::ffi::OsString>,
    env: impl Fn(Harness) -> Result<std::collections::BTreeMap<String, String>, String>,
) -> Result<Asker, String> {
    let mut reasons = Vec::new();
    for harness in titles.candidates() {
        let found = match profile.unavailable(harness) {
            Some(reason) => Err(reason),
            None => env(harness).and_then(|env| {
                let program =
                    crate::harness::find_bin(harness.as_str(), bin(harness).as_deref(), &env)?;
                Ok(Asker {
                    harness,
                    program,
                    env,
                })
            }),
        };
        match found {
            Ok(asker) => return Ok(asker),
            Err(reason) => reasons.push(reason),
        }
    }
    Err(reasons.join("; "))
}

/// Claims `session` for a generation, unless it isn't to have one: the
/// text of its first prompt sent, without an agent's header or a browser
/// note's layout. A session whose first prompt has no text (only
/// attachments, say) isn't claimed.
fn claim(db: &rusqlite::Connection, session: &str) -> rusqlite::Result<Option<String>> {
    let first: Option<(String, String)> = db
        .query_row(
            "SELECT text, attachments FROM prompts WHERE session_id = ?1 \
             AND status = 'dispatched' ORDER BY queued_at, seq LIMIT 1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some(text) = first
        .map(|(t, attachments)| {
            let text = chasm_model::without_agent_header(&t);
            let attachments = crate::attach::from_json(&attachments);
            (chasm_model::browser_note::shown_with(text, &attachments).trim()).to_owned()
        })
        .filter(|t| !t.is_empty())
    else {
        return Ok(None);
    };
    let claimed = db.execute(
        "UPDATE sessions SET title_claimed = 1 WHERE session_id = ?1 AND title_claimed = 0 \
         AND renamed IS NULL AND generated_title IS NULL \
         AND session_id NOT IN (SELECT session_id FROM session_forks) \
         AND session_id NOT IN (SELECT session_id FROM session_handovers) \
         AND session_id NOT IN (SELECT session_id FROM session_imports)",
        [session],
    )?;
    Ok((claimed > 0).then_some(text))
}

/// Releases the claim of `session`, whose generation failed, so it is
/// offered again.
fn release(db: &rusqlite::Connection, session: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE sessions SET title_claimed = 0 \
         WHERE session_id = ?1 AND generated_title IS NULL",
        [session],
    )?;
    Ok(())
}

/// Releases every claim no generation holds: those of sessions without a
/// title, a name or a side chat's (which is never generated), left by a
/// call that failed or by a chasmd that stopped during one.
fn release_stale(db: &rusqlite::Connection) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE sessions SET title_claimed = 0 WHERE title_claimed = 1 \
         AND generated_title IS NULL AND renamed IS NULL AND side_chat_of IS NULL",
        [],
    )
}

/// The arguments of a `claude` call for a title, after the program and
/// before the message ([`claude_args`]).
fn argv(model: &str) -> Vec<String> {
    claude_args(model, INSTRUCTIONS)
}

/// The arguments of a `claude` call with `system_prompt`, after the
/// program and before the message: no tools, hooks, MCP servers or slash
/// commands, and no session kept. Only the user's settings are read, for
/// the account's login.
fn claude_args(model: &str, system_prompt: &str) -> Vec<String> {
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
        "user",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--system-prompt",
        system_prompt,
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
    let never = std::sync::atomic::AtomicBool::new(false);
    match ask(program, args, env, dir, TIMEOUT, 64 << 10, &never, false) {
        Ok(answer) => Ok(String::from_utf8_lossy(&answer.stdout).into_owned()),
        Err(AskError::TimedOut) => Err(format!("no answer in {}s", TIMEOUT.as_secs())),
        Err(e) => Err(e.to_string()),
    }
}

/// A one-shot agent's answer ([`ask`]).
pub(crate) struct Answer {
    /// Its stdout, up to the cap.
    pub stdout: Vec<u8>,
    /// It went past the cap, so `stdout` is only its start.
    pub truncated: bool,
    /// It reached its end of file, so `stdout` is all of it up to the cap.
    pub eof: bool,
}

/// Why [`ask`] has no answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AskError {
    /// The program didn't start.
    Start(String),
    /// It failed: its exit status and [`reason`].
    Failed(String),
    TimedOut,
    /// `stop` was set.
    Stopped,
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AskError::Start(e) | AskError::Failed(e) => f.write_str(e),
            AskError::TimedOut => f.write_str("no answer in time"),
            AskError::Stopped => f.write_str("stopped"),
        }
    }
}

/// Runs `program`, a one-shot agent, with `args` and `env` only, in
/// `dir`, with no stdin, in a process group of its own: its stdout, kept
/// up to `cap` bytes, if it succeeded within `timeout`. The group is
/// killed at the deadline, once `stop` is set, and if this thread unwinds.
/// `strict` also stops it once its output passes `cap` and kills what is
/// left of its group when it exits.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ask(
    program: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
    dir: &Path,
    timeout: Duration,
    cap: usize,
    stop: &std::sync::atomic::AtomicBool,
    strict: bool,
) -> Result<Answer, AskError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env)
        .current_dir(dir)
        .stdin(Stdio::null());
    chasm_core::spawn::reset_signal_mask(&mut command);
    let mut run = Run::spawn(&mut command, cap)
        .map_err(|e| AskError::Start(format!("cannot start {program}: {e}")))?;
    if strict {
        run.stop_at_cap();
        run.kill_group_at_exit();
    }
    #[cfg(test)]
    let timeout = test_limit::started(timeout);
    let status = run
        .wait_until(timeout, stop)
        .map_err(|e| AskError::Failed(e.to_string()))?;
    match status {
        Some(status) if status.success() => Ok(Answer {
            stdout: std::mem::take(&mut run.stdout),
            truncated: run.stdout_truncated,
            eof: run.stdout_eof,
        }),
        Some(status) => {
            let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
            Err(AskError::Failed(format!(
                "{status}: {}",
                reason(&run.log().text, &stdout)
            )))
        }
        None if stop.load(std::sync::atomic::Ordering::Acquire) => Err(AskError::Stopped),
        // Stopped at the cap.
        None if strict && run.stdout_truncated => Ok(Answer {
            stdout: std::mem::take(&mut run.stdout),
            truncated: true,
            eof: false,
        }),
        None => Err(AskError::TimedOut),
    }
}

/// Lets a test decide when a started program's time runs out, so that how
/// fast the machine starts programs doesn't.
#[cfg(test)]
pub(crate) mod test_limit {
    use std::cell::RefCell;
    use std::time::Duration;

    type Limit = Box<dyn FnMut(Duration) -> Duration>;

    thread_local! {
        static LIMIT: RefCell<Option<Limit>> = const { RefCell::new(None) };
    }

    /// Runs `f`, asking `limit` about each program that a check or a
    /// one-shot call starts on this thread: given the time the program has
    /// left, how long it gets.
    pub(crate) fn with<R>(
        limit: impl FnMut(Duration) -> Duration + 'static,
        f: impl FnOnce() -> R,
    ) -> R {
        LIMIT.set(Some(Box::new(limit)));
        let out = f();
        LIMIT.set(None);
        out
    }

    pub(crate) fn started(left: Duration) -> Duration {
        LIMIT.with_borrow_mut(|limit| limit.as_mut().map_or(left, |limit| limit(left)))
    }
}

/// Why a call failed, from its output: the last line of its stderr, else
/// of its stdout, where `claude -p` writes an error such as not being
/// signed in. Cut to [`MAX_REASON`] characters.
pub(crate) fn reason(stderr: &str, stdout: &str) -> String {
    let last = |text: &str| {
        text.lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned)
    };
    let line = last(stderr)
        .or_else(|| last(stdout))
        .unwrap_or_else(|| "no output".to_owned());
    chasm_model::shorten(&line, MAX_REASON)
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
    use crate::harness::driver;
    use chasm_model::{RunOutcome, RunSeq, TurnCause, TurnEnd, TurnId, TurnOutcome, WorkClock};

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
    fn the_call_keeps_no_session_and_has_no_tools() {
        let args = argv("haiku");
        assert_eq!(args[..3], ["-p", "--model", "haiku"]);
        assert!(args.iter().any(|a| a == "--no-session-persistence"));
        let value = |flag: &str| &args[args.iter().position(|a| a == flag).unwrap() + 1];
        assert_eq!(value("--tools"), "");
        assert_eq!(value("--system-prompt"), INSTRUCTIONS);
    }

    #[test]
    fn the_call_reads_the_users_settings_for_its_login() {
        // An account signed in through an `apiKeyHelper` or a gateway's
        // `env` in the profile's settings.json is otherwise not signed in.
        let args = argv("haiku");
        let value = |flag: &str| &args[args.iter().position(|a| a == flag).unwrap() + 1];
        assert_eq!(value("--setting-sources"), "user");
        assert!(value("--settings").contains("disableAllHooks"));
    }

    #[test]
    fn a_failed_call_is_explained_by_its_stderr_else_its_stdout() {
        assert_eq!(reason("warn\nboom\n\n", "Not logged in"), "boom");
        assert_eq!(
            reason("", "Not logged in · Please run /login\n"),
            "Not logged in · Please run /login"
        );
        assert_eq!(reason(" \n", ""), "no output");
        assert!(reason("", &"x".repeat(1000)).chars().count() <= MAX_REASON + 1);
    }

    fn ended(outcome: TurnOutcome, at_ms: i64) -> LiveState {
        LiveState {
            last_turn: Some(TurnId {
                run: RunSeq(1),
                n: 1,
            }),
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
        }
    }

    #[test]
    fn a_session_is_wanted_once_a_turn_ended_however_long_ago() {
        for harness in Harness::ALL {
            let driver = driver(harness);
            assert!(!wanted(&LiveState::default(), driver));
            assert!(wanted(&ended(TurnOutcome::Completed {}, 1), driver));
            assert!(wanted(&ended(TurnOutcome::Interrupted {}, 1), driver));
            let failed = TurnOutcome::Error {
                message: "overloaded".into(),
            };
            assert!(wanted(&ended(failed, 1), driver));
            let mut named = ended(TurnOutcome::Completed {}, 1);
            named.title = Some("Agent's own".into());
            assert!(!wanted(&named, driver));
        }
    }

    #[test]
    fn a_session_is_wanted_during_a_turn_a_sent_prompt_started() {
        let run = RunSeq(1);
        let turn = TurnId { run, n: 1 };
        let mut live = LiveState {
            last_turn: Some(turn),
            run: RunState::Running { run },
            ..LiveState::default()
        };
        let running = |cause| TurnState::Running {
            turn,
            cause,
            since_ms: 0,
            work: WorkClock::start(0),
        };
        // A turn the agent started on its own has no prompt to title.
        live.turn = running(TurnCause::Resume {});
        for harness in Harness::ALL {
            assert!(!wanted(&live, driver(harness)));
        }
        live.turn = running(TurnCause::Prompt {
            action: None,
            message: None,
        });
        for harness in Harness::ALL {
            assert!(!wanted(&live, driver(harness)));
        }
        // Codex, Pi and agy show the action of chasm's write.
        let action = Some(chasm_model::ActionId(ulid::Ulid(1)));
        live.turn = running(TurnCause::Prompt {
            action,
            message: None,
        });
        for harness in [Harness::Codex, Harness::Pi, Harness::Agy] {
            assert!(wanted(&live, driver(harness)));
        }
        live.turn = running(TurnCause::Steer { action });
        for harness in [Harness::Codex, Harness::Pi, Harness::Agy] {
            assert!(wanted(&live, driver(harness)));
        }
        // Claude names the user message chasm wrote.
        live.turn = running(TurnCause::Prompt {
            action: None,
            message: Some("01563e3a-b5d3-d676-4c61-efb99302bd5b".into()),
        });
        assert!(wanted(&live, driver(Harness::Claude)));
        live.title = Some("Agent's own".into());
        for harness in Harness::ALL {
            assert!(!wanted(&live, driver(harness)));
        }
    }

    #[test]
    fn a_session_whose_run_was_killed_during_its_first_turn_is_wanted() {
        let run = RunSeq(1);
        let mut live = LiveState {
            last_turn: Some(TurnId { run, n: 1 }),
            ..LiveState::default()
        };
        live.run = RunState::Ended {
            run,
            outcome: RunOutcome::Exited {
                status: None,
                signal: Some(15),
            },
            at_ms: 1,
            cut_turn: live.last_turn,
            cut_tasks: false,
        };
        assert!(wanted(&live, driver(Harness::Claude)));
        // A run that ended before any prompt reached it has nothing to
        // title.
        live.last_turn = None;
        assert!(!wanted(&live, driver(Harness::Claude)));
    }

    fn db() -> (tempfile::TempDir, rusqlite::Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("chasm.sqlite")).unwrap();
        (dir, db)
    }

    fn add(db: &rusqlite::Connection, session: &str, prompt: &str) {
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, created_at) \
             VALUES (?1, 'work', '/tmp/project', 0)",
            [session],
        )
        .unwrap();
        db.execute(
            "INSERT INTO prompts (session_id, action_id, text, mode, status, queued_at) \
             VALUES (?1, ?1, ?2, 'queue', 'dispatched', 0)",
            [session, prompt],
        )
        .unwrap();
    }

    fn claimed(db: &rusqlite::Connection, session: &str) -> bool {
        db.query_row(
            "SELECT title_claimed FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn a_browser_notes_title_comes_from_its_comment() {
        let layout = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;
        let crop = |layout: Option<&str>| chasm_model::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: Some("browser-note.png".into()),
            layout: layout.map(str::to_owned),
            callouts: None,
        };
        let old = chasm_model::browser_note::wire("Tighten card", &[crop(Some(layout))]);
        let quote = format!("Why did this send?\n\n{old}");
        let (_dir, db) = db();
        for (session, text, crop, title) in [
            ("old", old.as_ref(), crop(None), "Tighten card"),
            ("quote", &quote, crop(Some(layout)), &quote),
        ] {
            add(&db, session, text);
            db.execute(
                "UPDATE prompts SET attachments = ?2 WHERE session_id = ?1",
                [session, &crate::attach::to_json(&[crop])],
            )
            .unwrap();
            assert_eq!(claim(&db, session).unwrap().as_deref(), Some(title));
        }
    }

    #[test]
    fn a_failed_generation_is_claimable_again() {
        let (_dir, db) = db();
        add(&db, "s1", "Fix the login form");
        assert_eq!(
            claim(&db, "s1").unwrap().as_deref(),
            Some("Fix the login form")
        );
        assert_eq!(claim(&db, "s1").unwrap(), None, "claimed once at a time");
        release(&db, "s1").unwrap();
        assert!(!claimed(&db, "s1"));
        assert_eq!(
            claim(&db, "s1").unwrap().as_deref(),
            Some("Fix the login form")
        );
    }

    #[test]
    fn claims_without_a_title_are_released_at_start() {
        let (_dir, db) = db();
        for s in ["failed", "titled", "named", "side"] {
            add(&db, s, "Fix the login form");
            db.execute(
                "UPDATE sessions SET title_claimed = 1 WHERE session_id = ?1",
                [s],
            )
            .unwrap();
        }
        db.execute_batch(
            "UPDATE sessions SET generated_title = 'Login form fix' WHERE session_id = 'titled';
             UPDATE sessions SET renamed = 'login' WHERE session_id = 'named';
             UPDATE sessions SET side_chat_of = 'failed' WHERE session_id = 'side';",
        )
        .unwrap();
        assert_eq!(release_stale(&db).unwrap(), 1);
        assert!(!claimed(&db, "failed"));
        assert!(claimed(&db, "titled") && claimed(&db, "named") && claimed(&db, "side"));
        assert!(claim(&db, "failed").unwrap().is_some());
    }
}
