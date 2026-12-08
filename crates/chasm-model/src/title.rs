//! A prompt as a session title, for sessions their agent named nothing.

/// How the header [`agent_message_header`] puts ahead of a prompt starts.
const AGENT_MESSAGE: &str = "[Message from agent ";

/// The header an agent's prompt to another starts with, so the receiver
/// knows who wrote it and how to answer.
pub fn agent_message_header(sender: &str) -> String {
    format!(
        "{AGENT_MESSAGE}{sender}, sent through chasm. Reply with: \
         chasm agent send {sender} \"<reply>\"]\n\n"
    )
}

/// `text` past an [`agent_message_header`], if it starts with one.
pub fn without_agent_header(text: &str) -> &str {
    let trimmed = text.trim_start();
    match trimmed.find("]\n") {
        Some(end) if is_agent_header(&trimmed[..=end]) => trimmed[end + 2..].trim_start(),
        _ => text,
    }
}

/// The longest title [`prompt_title`] makes, in characters before its
/// ellipsis.
pub const PROMPT_TITLE: usize = 80;

/// A prompt as a title: one line of it as plain text, cut at a word to
/// [`PROMPT_TITLE`] characters with an ellipsis. `None` for a prompt with
/// no text.
///
/// Markdown is read as plain text: fence lines, blank lines, rules and an
/// [`agent_message_header`] are skipped, markup is stripped and a leading
/// shell prompt (`~/c/chasm % `, `$ `) dropped. The line is the prompt's
/// first prose line, unless the prompt opens with a paste: a fenced block,
/// a shell command or log output, or a line introducing it (`Here's the
/// error:`). Then a question after the paste stands for it, else the prose
/// that follows the paste, else the introduction, the first pasted line
/// outside a fence, or the first line inside one.
pub fn prompt_title(text: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut fenced_first = None;
    let mut fence: Option<(char, usize)> = None;
    let mut pasted = false;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some((c, n, rest)) = fence_marker(line) {
            match fence {
                None => {
                    fence = Some((c, n));
                    pasted = true;
                    continue;
                }
                Some((open, len)) if c == open && n >= len && rest.is_empty() => {
                    fence = None;
                    continue;
                }
                Some(_) => {}
            }
        }
        if line.is_empty() || is_rule(line) || is_agent_header(line) {
            continue;
        }
        if fence.is_some() {
            if fenced_first.is_none() {
                let (line, _) = strip_shell_prompt(line);
                fenced_first = Some(collapse(line)).filter(|l| !l.is_empty());
            }
            continue;
        }
        // Indented as Markdown's code blocks are.
        let indented = raw.starts_with("    ") || raw.starts_with('\t');
        let (bare, prompted) = strip_shell_prompt(strip_block_markup(line));
        let text = collapse(&strip_inline_markup(bare));
        if text.is_empty() {
            continue;
        }
        let noisy = prompted || indented || looks_like_output(line);
        let intro = !noisy && text.ends_with(':');
        lines.push(Line {
            text,
            noisy,
            intro,
            after_paste: pasted,
        });
        pasted |= noisy || intro;
    }
    let pick = |f: &dyn Fn(&Line) -> bool| lines.iter().find(|l| f(l)).map(|l| l.text.clone());
    let prose = |l: &Line| !l.noisy && !l.intro;
    let line = pick(&|l| prose(l) && !l.after_paste)
        .or_else(|| pick(&|l| prose(l) && l.text.ends_with('?')))
        .or_else(|| pick(&prose))
        .or_else(|| pick(&|l| l.intro).map(|t| t.trim_end_matches(':').trim_end().to_owned()))
        .or_else(|| pick(&|_| true))
        .or(fenced_first)?;
    Some(shorten(&line, PROMPT_TITLE))
}

/// One line outside fences, as [`prompt_title`] weighs it.
struct Line {
    text: String,
    /// A shell command, log or other output rather than prose.
    noisy: bool,
    /// Prose introducing what follows, ending in a colon.
    intro: bool,
    /// A paste came before it.
    after_paste: bool,
}

fn is_agent_header(line: &str) -> bool {
    line.starts_with(AGENT_MESSAGE) && line.ends_with(']')
}

/// A fence line's character, its length and what follows it.
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let c = line.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = line.chars().take_while(|x| *x == c).count();
    (n >= 3).then(|| (c, n, line[n..].trim()))
}

/// `---`, `***` or `___`, spaced or not.
fn is_rule(line: &str) -> bool {
    let mut chars = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = chars.next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };
    let rest: Vec<char> = chars.collect();
    rest.len() >= 2 && rest.iter().all(|c| *c == first)
}

/// Starts of lines that are output rather than something a person wrote.
const OUTPUT_STARTS: &[&str] = &[
    "at ",
    "error[",
    "error:",
    "Error:",
    "warning:",
    "Traceback",
    "thread '",
    "Compiling ",
    "Finished ",
    "Building ",
    "Running ",
    "File \"",
    "{",
    "[",
    "<",
    "|",
    "/",
    "~/",
    "./",
    "-->",
];

fn looks_like_output(line: &str) -> bool {
    // A line opening with a link is prose.
    if line.starts_with('[') && link(&line.chars().collect::<Vec<_>>(), 0).is_some() {
        return false;
    }
    if OUTPUT_STARTS.iter().any(|s| line.starts_with(s)) {
        return true;
    }
    // A timestamp: 2026-12-08, 12:04:31, 2026/12/08.
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    (2..=4).contains(&digits)
        && line[digits..].starts_with(['-', ':', '/'])
        && line[digits + 1..].starts_with(|c: char| c.is_ascii_digit())
}

/// The line past a leading blockquote, heading, list or task marker.
fn strip_block_markup(mut line: &str) -> &str {
    loop {
        let before = line;
        line = line.trim_start();
        if let Some(rest) = line.strip_prefix('>') {
            line = rest;
        } else if line.starts_with('#') {
            let hashes = line.chars().take_while(|c| *c == '#').count();
            if hashes <= 6 && line[hashes..].starts_with(' ') {
                line = &line[hashes..];
            }
        } else if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m)) {
            line = rest;
        } else if let Some(rest) = ["[ ] ", "[x] ", "[X] "]
            .iter()
            .find_map(|m| line.strip_prefix(m))
        {
            line = rest;
        } else {
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            if (1..=3).contains(&digits)
                && let Some(rest) = line[digits..]
                    .strip_prefix(". ")
                    .or_else(|| line[digits..].strip_prefix(") "))
            {
                line = rest;
            }
        }
        if line == before {
            return line;
        }
    }
}

/// The line past a leading shell prompt, and whether it had one:
/// `$ cmd`, `% cmd`, `❯ cmd`, `~/c/chasm % cmd`, `user@host:~/x$ cmd`.
fn strip_shell_prompt(line: &str) -> (&str, bool) {
    const SIGILS: [&str; 5] = ["$", "%", "#", "❯", "➜"];
    let mut words = line.split_whitespace();
    let Some(first) = words.next() else {
        return (line, false);
    };
    let pathish = |w: &str| w.contains(['/', '~', '@', ':']);
    // `word` is a slice of `line`: what follows it.
    let after = |word: &str| {
        let at = word.as_ptr() as usize - line.as_ptr() as usize + word.len();
        line[at..].trim_start()
    };
    // `#` alone is a heading or a comment, never a prompt.
    if SIGILS[..2].contains(&first) || first == "❯" || first == "➜" {
        return (after(first), true);
    }
    if pathish(first) {
        if let Some(second) = words.next()
            && SIGILS.contains(&second)
        {
            return (after(second), true);
        }
        if first.len() > 1 && SIGILS[..3].iter().any(|s| first.ends_with(s)) {
            return (after(first), true);
        }
    }
    (line, false)
}

/// The line with inline markup gone: images and links by their text,
/// code spans by their code as written, emphasis markers dropped. A `*`
/// or `_` inside a word, as in `snake_case` or `2*3`, stays.
fn strip_inline_markup(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut code = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '`' {
            code = !code;
            i += 1;
            continue;
        }
        if code {
            out.push(c);
            i += 1;
            continue;
        }
        let image = c == '!' && chars.get(i + 1) == Some(&'[');
        if (c == '[' || image)
            && let Some((label, end)) = link(&chars, i + usize::from(image))
        {
            out.extend(&chars[label.0..label.1]);
            i = end;
            continue;
        }
        let word = |at: Option<&char>| at.is_some_and(|c| c.is_alphanumeric());
        let intraword = i > 0 && word(chars.get(i - 1)) && word(chars.get(i + 1));
        match c {
            '~' if chars.get(i + 1) == Some(&'~') => i += 1,
            '*' | '_' if !intraword => {}
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// `[label](target)` starting at `open`: the label's range and the index
/// past the link. A label or target longer than [`LINK_PART`] isn't one,
/// so a line of brackets takes linear time.
fn link(chars: &[char], open: usize) -> Option<((usize, usize), usize)> {
    let within = |from: usize, end: char| {
        let mut part = chars.get(from..)?.iter().take(LINK_PART);
        part.position(|c| *c == end).map(|at| from + at)
    };
    let close = within(open, ']')?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = within(close + 1, ')')?;
    Some(((open + 1, close), end + 1))
}

/// The longest label or target [`link`] looks for.
const LINK_PART: usize = 500;

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` cut to `max` characters, at the last word past half of them if
/// there is one, with an ellipsis.
pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max).collect();
    let at_word = cut
        .rfind(' ')
        .filter(|at| cut[..*at].chars().count() >= max / 2);
    let kept = at_word.map_or(cut.as_str(), |at| &cut[..at]);
    let mut out = kept
        .trim_end_matches(|c: char| c.is_whitespace() || ",;:-–—".contains(c))
        .to_owned();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(text: &str) -> Option<String> {
        prompt_title(text)
    }

    #[test]
    fn a_fenced_shell_paste_is_titled_by_its_command() {
        // The first prompt of a session pasted from a terminal.
        let text = "```\n~/c/chasm % just install\nmain\nscripts/install \"$@\"\n   \
                    Compiling chasm-config v0.1.0 (/Users/r/code/chasm/crates/chasm-config)\n   \
                    Building [=====>  ] 199/207: chasm-shim, chasm-daemon\n```";
        assert_eq!(title(text).as_deref(), Some("just install"));
    }

    #[test]
    fn a_question_after_a_paste_stands_for_it() {
        let text = "```\nthread 'main' panicked at src/lib.rs:4:5\nindex out of bounds\n```\n\n\
                    Why does the parser panic on empty input?";
        assert_eq!(
            title(text).as_deref(),
            Some("Why does the parser panic on empty input?")
        );
        let intro = "Here's the error:\n\n```\nerror[E0308]: mismatched types\n```\n\
                     Can you fix it?";
        assert_eq!(title(intro).as_deref(), Some("Can you fix it?"));
        // Unfenced: a log, then the question.
        let log = "$ cargo test\n   Compiling foo v0.1.0\nerror: could not compile `foo`\n\
                   what is wrong with the build?";
        assert_eq!(title(log).as_deref(), Some("what is wrong with the build?"));
    }

    #[test]
    fn a_request_after_a_fenced_paste_stands_for_it() {
        let text = "```rust\nfn main() {}\n```\nAdd a test for this";
        assert_eq!(title(text).as_deref(), Some("Add a test for this"));
        let text = "$ cargo test\nerror: failed to compile\nFix the parser";
        assert_eq!(title(text).as_deref(), Some("Fix the parser"));
    }

    #[test]
    fn a_request_before_a_paste_comes_first() {
        let text = "Fix the flaky reconnect test\n\n```\nFAILED tests::reconnect\n```\n\
                    Is it the timeout?";
        assert_eq!(title(text).as_deref(), Some("Fix the flaky reconnect test"));
    }

    #[test]
    fn an_introduction_titles_a_paste_with_nothing_after_it() {
        let text = "Here is the build log:\n```\nerror: linker failed\n```";
        assert_eq!(title(text).as_deref(), Some("Here is the build log"));
    }

    #[test]
    fn a_shell_prompt_is_dropped() {
        assert_eq!(title("$ git status").as_deref(), Some("git status"));
        assert_eq!(
            title("raine@mbp:~/code/chasm$ just check").as_deref(),
            Some("just check")
        );
        assert_eq!(title("❯ cargo build").as_deref(), Some("cargo build"));
        assert_eq!(title("$HOME/x $ ls -la").as_deref(), Some("ls -la"));
        assert_eq!(title("~/a%b % make").as_deref(), Some("make"));
        // Prose with the same characters is left alone.
        assert_eq!(
            title("$50 budget, 100% done").as_deref(),
            Some("$50 budget, 100% done")
        );
    }

    #[test]
    fn markup_is_stripped() {
        assert_eq!(
            title("# Fix **the** `parse_input` bug in [lexer](src/lexer.rs)").as_deref(),
            Some("Fix the parse_input bug in lexer")
        );
        assert_eq!(
            title("> - [ ] _keep_ snake_case and 2*3 ~~old~~").as_deref(),
            Some("keep snake_case and 2*3 old")
        );
        assert_eq!(
            title("1. first step\n2. second").as_deref(),
            Some("first step")
        );
        assert_eq!(
            title("![shot](a.png) see this").as_deref(),
            Some("shot see this")
        );
        assert_eq!(
            title("Why does `__init__.py` skip `*.rs`?").as_deref(),
            Some("Why does __init__.py skip *.rs?")
        );
    }

    #[test]
    fn a_line_of_brackets_is_read_in_linear_time() {
        let text = format!("{}\nwhat is this?", "[".repeat(200_000));
        let started = std::time::Instant::now();
        assert_eq!(title(&text).as_deref(), Some("what is this?"));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn rules_and_empty_fences_give_no_title() {
        assert_eq!(title(" \n\t"), None);
        assert_eq!(title("```\n```"), None);
        assert_eq!(title("---\n***"), None);
        assert_eq!(title("---\nhello").as_deref(), Some("hello"));
    }

    #[test]
    fn an_unclosed_fence_runs_to_the_end() {
        assert_eq!(
            title("~~~\nls -la\nWhy is this empty?").as_deref(),
            Some("ls -la")
        );
    }

    #[test]
    fn a_long_line_is_cut_at_a_word() {
        let text = "Refactor the session actor so that publishing facts never blocks on the \
                    database connection when a long checkpoint is running";
        let t = title(text).unwrap();
        assert!(t.chars().count() <= PROMPT_TITLE + 1, "{t}");
        assert_eq!(
            t,
            "Refactor the session actor so that publishing facts never blocks on the…"
        );
        // One long word is cut inside it.
        let word = "x".repeat(130);
        let t = title(&word).unwrap();
        assert_eq!(t.chars().count(), PROMPT_TITLE + 1);
        assert!(t.ends_with('…'));
        assert_eq!(title(&"y".repeat(80)).unwrap(), "y".repeat(80));
    }

    #[test]
    fn whitespace_collapses() {
        assert_eq!(
            title("  fix\tthe    thing  ").as_deref(),
            Some("fix the thing")
        );
    }

    #[test]
    fn a_prompt_from_another_agent_is_titled_by_its_message_not_its_header() {
        let sender = "01JEB6Q8Z3";
        let text = agent_message_header(sender) + "fix the parser\nthen test";
        assert_eq!(without_agent_header(&text), "fix the parser\nthen test");
        assert_eq!(without_agent_header("plain [x]\ntext"), "plain [x]\ntext");
        assert_eq!(title(&text).as_deref(), Some("fix the parser"));
        assert_eq!(title(&agent_message_header(sender)), None);
    }
}
