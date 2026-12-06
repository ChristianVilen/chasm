//! Naming a branch from the prompt that starts work in it, for a worktree
//! created without a name: a cheap model proposes one, made into a branch
//! name here; a name taken from the prompt's first words stands in when
//! the model can't answer.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use chasm_catalog::proc::Run;

/// The model `claude` is asked with.
pub const MODEL: &str = "haiku";
/// The longest branch name made, in bytes.
const MAX_LEN: usize = 40;
/// The most bytes of the prompt the model is shown.
const MAX_PROMPT: usize = 4000;
const INSTRUCTIONS: &str = "Name a git branch for the task below. Answer with the \
branch name only: 2 to 5 lowercase English words joined by hyphens, no prefix, no \
quotes, no explanation.";

/// Asks `claude`, run as `program` in `cwd` with `env`, for a branch name
/// for `prompt`. The answer is made a branch name with [`branch_name`].
/// No tools, no session kept, no settings' hooks or MCP servers.
pub fn ask(
    program: &Path,
    cwd: &Path,
    env: &[(OsString, OsString)],
    prompt: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut shown = prompt.trim();
    if shown.len() > MAX_PROMPT {
        let mut end = MAX_PROMPT;
        while !shown.is_char_boundary(end) {
            end -= 1;
        }
        shown = &shown[..end];
    }
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .args([
            "-p",
            "--model",
            MODEL,
            "--no-session-persistence",
            "--tools",
            "",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--setting-sources",
            "",
            "--system-prompt",
            INSTRUCTIONS,
        ])
        .arg(format!("<task>\n{shown}\n</task>"));
    let mut run = Run::spawn(&mut cmd, 4096)
        .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
    let status = run
        .wait(timeout)
        .map_err(|e| format!("reading claude's answer failed: {e}"))?;
    match status {
        Some(status) if status.success() => {
            let answer = String::from_utf8_lossy(&run.stdout).into_owned();
            branch_name(&answer).ok_or_else(|| format!("claude answered {:?}", answer.trim()))
        }
        Some(status) => {
            let log = run.log();
            Err(format!("claude failed ({status}): {}", log.text.trim()))
        }
        None => Err(format!("claude didn't answer in {}s", timeout.as_secs())),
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
    fn the_fallback_takes_the_first_words() {
        assert_eq!(
            fallback("Fix the flaky login test, then push").as_deref(),
            Some("fix-the-flaky-login-test")
        );
        assert_eq!(fallback("äää ööö"), None);
    }
}
