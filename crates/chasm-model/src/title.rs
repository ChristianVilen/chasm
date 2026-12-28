//! A prompt as a session title, for sessions their agent named nothing.

/// How the header [`agent_message_header`] puts ahead of a prompt starts.
const AGENT_MESSAGE: &str = "[Message from agent ";

/// The header an agent's prompt to another starts with, so the receiver
/// knows who wrote it. It names no way to answer: chasm reports the end of
/// the turn the prompt joins to its sender, reply and all.
pub fn agent_message_header(sender: &str) -> String {
    format!("{AGENT_MESSAGE}{sender}, sent through chasm.]\n\n")
}

/// The header of the first prompt of a session an agent started detached
/// (`chasm agent new --detach`): it says who wrote it, and that the session
/// is the user's to continue, its replies going to nobody else. Read as an
/// [`agent_message_header`].
pub fn detached_message_header(sender: &str) -> String {
    format!(
        "{AGENT_MESSAGE}{sender}, sent through chasm. It started this session \
         for the user to continue with you: your replies go to the user, not \
         back to {sender}.]\n\n"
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
///
/// A file mention (`@"a path/Plan.md"`, `@/abs/path`, `@~/x`) is not
/// text: it is dropped, and a prompt of nothing else is titled by the
/// first mentioned file's name. One of review comments is titled as
/// [`review_prompt`](crate::review_prompt) names it.
pub fn prompt_title(text: &str) -> Option<String> {
    // A browser note is titled by its comment, never its layout.
    shown_title(crate::browser_note::shown(text))
}

/// [`prompt_title`] of a prompt sent with `attachments`: all its text if
/// its crops carry their layouts ([`crate::browser_note::shown_with`]).
pub fn prompt_title_with(text: &str, attachments: &[crate::Attachment]) -> Option<String> {
    shown_title(crate::browser_note::shown_with(text, attachments))
}

/// [`prompt_title`] of the text a chat shows of a prompt.
fn shown_title(text: &str) -> Option<String> {
    if let Some(name) = crate::review_prompt::name(text) {
        return (name.own.and_then(typed_title)).or(name.theirs);
    }
    typed_title(text)
}

/// [`prompt_title`] of what a person typed.
fn typed_title(text: &str) -> Option<String> {
    let (typed, first_file) = title_mentions(text);
    title_of(&typed).or_else(|| first_file.map(|name| shorten(&name, PROMPT_TITLE)))
}

/// `text` with worktrees, git references and GitHub items named, file mentions removed, and the name of the first
/// file mentioned. A quoted mention is any `@"…"` on one line; an unquoted
/// one is `@` and a word that is a path: absolute, `~/`, `./` or `../`.
fn title_mentions(text: &str) -> (String, Option<String>) {
    if !text.contains('@') {
        return (text.to_owned(), None);
    }
    let mut out = String::with_capacity(text.len());
    let mut first = None;
    let mut at_word = true;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            at_word = true;
        } else if at_word && c == '@' {
            if let Some((worktree, used)) = crate::WorktreeMention::parse(rest) {
                out.push_str(&worktree.name());
                rest = &rest[used..];
                at_word = false;
                continue;
            }
            if let Some((reference, used)) = crate::GitReference::parse(rest) {
                out.push_str(&reference.name());
                rest = &rest[used..];
                at_word = false;
                continue;
            }
            if let Some((item, used)) = crate::GithubMention::parse(rest) {
                out.push_str(&item.name());
                rest = &rest[used..];
                at_word = false;
                continue;
            }
            if let Some((path, used)) = mention_at(rest) {
                if first.is_none() {
                    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
                    first = Some(name.to_owned()).filter(|n| !n.is_empty());
                }
                rest = &rest[used..];
                continue;
            }
            at_word = false;
        } else {
            at_word = false;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    (out, first)
}

/// The path of the file mention `rest` starts with, and its length.
fn mention_at(rest: &str) -> Option<(&str, usize)> {
    if rest.starts_with("@\"") {
        return crate::quoted_path(rest).filter(|(path, _)| !path.is_empty());
    }
    let word = &rest[1..rest.find(char::is_whitespace).unwrap_or(rest.len())];
    let word = word.trim_end_matches([',', ';', ':', '!', '?', ')', ']', '}', '.', '\'']);
    let path = ["/", "~/", "./", "../"].iter().any(|p| word.starts_with(p));
    (path && word.len() > 1 && !word.contains('@')).then(|| (word, word.len() + 1))
}

fn title_of(text: &str) -> Option<String> {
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
    fn a_notes_title_is_its_comment_and_keeps_a_quoted_note() {
        let layout = r#"{"viewport":[1,1],"region":[0,0,1,1],"elements":[]}"#;
        let crop = |layout: Option<&str>| crate::Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 1,
            name: Some("browser-note.png".into()),
            layout: layout.map(str::to_owned),
            callouts: None,
        };
        let old = crate::browser_note::wire("", &[crop(Some(layout))]).into_owned();
        assert_eq!(prompt_title_with(&old, &[crop(None)]), None);
        // A comment that is all an old note's text is still the title.
        let quoted = prompt_title_with(&old, &[crop(Some(layout))]).unwrap();
        assert!(quoted.starts_with("Browser crop (image 1)"), "{quoted}");
    }

    #[test]
    fn titles_name_worktrees_before_shortening_the_prompt() {
        let mut checkout = crate::WorktreeMention {
            project: "acme".into(),
            branch: Some("feature/login".into()),
            path: if cfg!(windows) {
                r"C:\my repos\acme-login"
            } else {
                "/my repos/acme-login"
            }
            .into(),
        };
        let branch = checkout.text();
        checkout.branch = None;
        assert_eq!(
            prompt_title(&format!("Compare {branch} with {}", checkout.text())).as_deref(),
            Some("Compare feature/login with acme-login (detached)")
        );
    }

    #[test]
    fn titles_name_a_git_reference_by_its_subject() {
        let commit = crate::GitReference::commit("6c15e8d0a1b2", "fix @typo");
        assert_eq!(
            title(&format!("squash {} into the last", commit.text())).as_deref(),
            Some("squash fix @typo into the last")
        );
    }

    #[test]
    fn file_mentions_are_not_part_of_a_title() {
        assert_eq!(
            title("@\"/home/someone/notes/My Plan.md\"\n\nReboot to windows").as_deref(),
            Some("Reboot to windows")
        );
        assert_eq!(
            title("Summarize @\"/home/someone/notes/Plan.md\" please").as_deref(),
            Some("Summarize please")
        );
        assert_eq!(
            title("@/home/someone/notes/Plan.md fix this").as_deref(),
            Some("fix this")
        );
        // Only the mention: the file's name.
        assert_eq!(
            title("@\"/home/someone/notes/My Plan.md\"").as_deref(),
            Some("My Plan.md")
        );
        assert_eq!(title("@~/notes/").as_deref(), Some("notes"));
        // Not file mentions.
        assert_eq!(
            title("ask @agent-fox about it").as_deref(),
            Some("ask @agent-fox about it")
        );
        assert_eq!(
            title("mail me@example.com").as_deref(),
            Some("mail me@example.com")
        );
        assert_eq!(
            title("@\"unclosed path").as_deref(),
            Some("@\"unclosed path")
        );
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
    fn a_prompt_from_another_agent_is_titled_by_its_message_not_its_header() {
        let sender = "01JEB6Q8Z3";
        let text = agent_message_header(sender) + "fix the parser\nthen test";
        assert_eq!(without_agent_header(&text), "fix the parser\nthen test");
        assert_eq!(without_agent_header("plain [x]\ntext"), "plain [x]\ntext");
        assert_eq!(title(&text).as_deref(), Some("fix the parser"));
        assert_eq!(title(&agent_message_header(sender)), None);
        let text = detached_message_header(sender) + "fix the parser";
        assert_eq!(without_agent_header(&text), "fix the parser");
        assert_eq!(title(&text).as_deref(), Some("fix the parser"));
    }
}
