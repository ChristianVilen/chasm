//! Naming a branch from the prompt that starts work in it, for a worktree
//! created without a name: a cheap model proposes one, made into a branch
//! name here; a name taken from the prompt's first words stands in when
//! the model can't answer.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use chasm_catalog::proc::Run;

/// The longest branch name made, in bytes.
const MAX_LEN: usize = 40;
/// The most bytes of the prompt the model is shown.
const MAX_PROMPT: usize = 4000;
/// What the model is told to do with the task.
pub const INSTRUCTIONS: &str = "Name a git branch for the task below. Answer with the \
branch name only: 2 to 5 lowercase English words joined by hyphens, no prefix, no \
quotes, no explanation.";

/// The task the model is shown: `prompt`, trimmed and cut to
/// [`MAX_PROMPT`] bytes, marked as the task.
pub fn task(prompt: &str) -> String {
    let mut shown = prompt.trim();
    if shown.len() > MAX_PROMPT {
        shown = &shown[..shown.floor_char_boundary(MAX_PROMPT)];
    }
    format!("<task>\n{shown}\n</task>")
}

/// The arguments `claude` is asked with for `prompt`, with `model`: no
/// tools, no session kept, no settings' hooks or MCP servers.
pub fn claude_args(model: &str, prompt: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--model",
        model,
        "--no-session-persistence",
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--setting-sources",
        "",
        "--system-prompt",
        INSTRUCTIONS,
    ]
    .map(str::to_owned)
    .into();
    args.push(task(prompt));
    args
}

/// Runs `program` with `args` in `cwd` with `env` for a branch name: its
/// answer made a branch name with [`branch_name`].
pub fn ask(
    program: &Path,
    cwd: &Path,
    env: &[(OsString, OsString)],
    args: &[String],
    timeout: Duration,
) -> Result<String, String> {
    let name = program.file_name().unwrap_or(program.as_os_str());
    let name = name.to_string_lossy();
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .args(args);
    let mut run = Run::spawn(&mut cmd, 4096)
        .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
    let status = run
        .wait(timeout)
        .map_err(|e| format!("reading {name}'s answer failed: {e}"))?;
    match status {
        Some(status) if status.success() => {
            let answer = String::from_utf8_lossy(&run.stdout).into_owned();
            branch_name(&answer).ok_or_else(|| format!("{name} answered {:?}", answer.trim()))
        }
        Some(status) => {
            let log = run.log();
            Err(format!("{name} failed ({status}): {}", log.text.trim()))
        }
        None => Err(format!("{name} didn't answer in {}s", timeout.as_secs())),
    }
}

/// A branch name from a model's answer: its first line that has a word,
/// with quotes and backticks dropped, slugged and cut at a word to
/// [`MAX_LEN`] bytes. `None` if nothing is left.
pub fn branch_name(answer: &str) -> Option<String> {
    let line = answer
        .lines()
        .map(|l| {
            l.trim()
                .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '*'))
        })
        .find(|l| l.chars().any(|c| c.is_ascii_alphanumeric()))?;
    // A label the model put before the name.
    let line = line.rsplit_once(": ").map_or(line, |(_, name)| name).trim();
    let slug = crate::config::slugify(line);
    let slug = cut(&slug, MAX_LEN);
    (!slug.is_empty()).then_some(slug)
}

/// A branch name from the prompt's first words, for when the model gives
/// none. `None` if the prompt has no ASCII word.
pub fn fallback(prompt: &str) -> Option<String> {
    let words: Vec<&str> = prompt
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(5)
        .collect();
    let slug = cut(&crate::config::slugify(&words.join("-")), MAX_LEN);
    (!slug.is_empty()).then_some(slug)
}

/// The branch name for work on issue `number`: `issue-`, the number and
/// the first words of its title.
pub fn for_issue(number: u64, title: &str) -> String {
    let name = format!("issue-{number}-{title}");
    cut(&crate::config::slugify(&name), MAX_LEN)
}

/// `slug` cut at a `-` to at most `max` bytes, or at `max` if it has no
/// `-` early enough.
fn cut(slug: &str, max: usize) -> String {
    if slug.len() <= max {
        return slug.to_owned();
    }
    let head = &slug[..max];
    match head.rfind('-') {
        Some(at) if at > 0 => head[..at].to_owned(),
        _ => head.trim_end_matches('-').to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_branch_names() {
        assert_eq!(
            branch_name("fix-login-redirect\n").as_deref(),
            Some("fix-login-redirect")
        );
        assert_eq!(
            branch_name("\n`Add Dark Mode Toggle`\nbecause …").as_deref(),
            Some("add-dark-mode-toggle")
        );
        assert_eq!(
            branch_name("Branch name: \"parse-panes\"").as_deref(),
            Some("parse-panes")
        );
        assert_eq!(branch_name(" \n``\n"), None);
        let long = branch_name("one-two-three-four-five-six-seven-eight-nine-ten").unwrap();
        assert!(long.len() <= MAX_LEN && !long.ends_with('-'), "{long}");
    }

    #[test]
    fn an_issue_s_title_becomes_a_safe_name() {
        for (title, name) in [
            (
                "Crash: panes don't resize",
                "issue-203-crash-panes-don-t-resize",
            ),
            (
                "../../etc; rm -rf ~ `x` @{1}.lock",
                "issue-203-etc-rm-rf-x-1-lock",
            ),
            ("Größe ändern", "issue-203-grosse-andern"),
            ("", "issue-203"),
            ("!?", "issue-203"),
            (
                "The sidebar forgets which project was folded",
                "issue-203-the-sidebar-forgets-which",
            ),
        ] {
            assert_eq!(for_issue(203, title), name);
        }
        assert_eq!(for_issue(203, &"x".repeat(300)), "issue-203");
    }

    #[test]
    fn the_fallback_takes_the_first_words() {
        assert_eq!(
            fallback("Fix the flaky login test, then push").as_deref(),
            Some("fix-the-flaky-login-test")
        );
        assert_eq!(fallback("äää ööö"), None);
    }
}
