//! The shell commands a reply gives its reader to run.
//!
//! Only a fenced block that names a shell counts. One with no language is
//! more often output, a diagram or a message than a command, so it doesn't.
//!
//! [`to_run`] says what of a block can be run at a click. It is strict where
//! [`last_command`] isn't: a command that is copied is read again before it
//! runs, one that is clicked isn't.

use comrak::nodes::NodeValue;
use comrak::{Arena, parse_document};

use crate::fences::lengthen;
use crate::github::options;

/// The first word of a fence's info string, lower case, that names a shell.
const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "ksh",
    "dash",
    "csh",
    "tcsh",
    "nu",
    "nushell",
    "shell",
    "shellscript",
    "shell-script",
    "shell-session",
    "shellsession",
    "sh-session",
    "bash-session",
    "console",
    "terminal",
    "powershell",
    "pwsh",
    "ps1",
    "cmd",
    "bat",
    "batch",
];

/// Those of [`SHELLS`] whose commands an interactive zsh, bash or fish takes.
const RUNNABLE: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "ksh",
    "dash",
    "shell",
    "shellscript",
    "shell-script",
];

/// Those of [`SHELLS`] that name a session, whose lines without a prompt are
/// output.
const SESSIONS: &[&str] = &[
    "shell-session",
    "shellsession",
    "sh-session",
    "bash-session",
    "console",
    "terminal",
];

/// The longest line that runs at a click, in characters: the end of a longer
/// one is too far out of view to have been read.
const MAX_LINE: usize = 500;
/// The most blanks in a row inside a line, and blank lines in a row, before
/// what follows them counts as pushed out of view.
const MAX_BLANKS: usize = 40;
const MAX_BLANK_LINES: usize = 8;
const MAX_LINES: usize = 200;

/// The command in the last shell block of the reply `markdown`, as the
/// block's Copy button copies it but for line breaks at its end, and with
/// a transcript cut to what was typed (see [`typed`]). A block whose
/// closing fence is missing may lack the end of its command, so it is
/// passed over. `streaming` says that the reply may go on.
pub fn last_command(markdown: &str, streaming: bool) -> Option<String> {
    // Most replies have no fence, and this parses.
    if !markdown.contains("```") && !markdown.contains("~~~") {
        return None;
    }
    let options = options(false);
    let (fenced, _) = lengthen(markdown, streaming, &options);
    let arena = Arena::new();
    let root = parse_document(&arena, &fenced, &options);
    let mut last = None;
    for node in root.descendants() {
        let data = node.data();
        if let NodeValue::CodeBlock(code) = &data.value
            && code.fenced
            && code.closed
            && names_shell(&code.info)
            && !code.literal.trim().is_empty()
        {
            let text = code.literal.trim_end_matches(['\n', '\r']);
            last = Some(typed(text).unwrap_or_else(|| text.to_owned()));
        }
    }
    last
}

fn names_shell(info: &str) -> bool {
    is_one_of(info, SHELLS)
}

fn is_one_of(info: &str, names: &[&str]) -> bool {
    let lang = info
        .trim_start()
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
        .next()
        .unwrap_or("");
    names.iter().any(|s| s.eq_ignore_ascii_case(lang))
}

/// What a click on the block of `text`, fenced as `lang`, runs: its text,
/// or of a transcript what was typed at the `$ ` prompts, both without
/// comments, which an interactive zsh doesn't take for such. `None` if the
/// reader may not see all of what would run, if commands can't surely be
/// told from output, or if the shell would wait for more.
pub fn to_run(lang: &str, text: &str) -> Option<String> {
    let session = is_one_of(lang, SESSIONS);
    if !(session || is_one_of(lang, RUNNABLE)) || !shows_all(text) {
        return None;
    }
    let mut lines = (text.lines()).filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
    let first = lines.next()?;
    let command = if first.starts_with("$ ") {
        typed(text)?
    } else if session || prompted(first) || lines.any(|l| l.starts_with("$ ")) {
        return None;
    } else {
        text.to_owned()
    };
    let command = without_comments(&command)?;
    let command = command.trim_matches('\n');
    (!command.trim().is_empty()).then(|| command.to_owned())
}

/// Whether `line` begins with a prompt other than `$ `, so that it and those
/// after it can't be told apart.
fn prompted(line: &str) -> bool {
    let line = line.trim_start();
    if ["$", "%", "❯", "➜", ">", "λ", "PS "]
        .iter()
        .any(|p| line.starts_with(p) && !line.starts_with("$(") && !is_variable(line))
    {
        return true;
    }
    // `user@host:~/dir$ ls`, `[user@host dir]# ls`, `bash-5.2$ ls`
    let Some(at) = ["$ ", "# ", "% "].iter().filter_map(|p| line.find(p)).min() else {
        return false;
    };
    let before = &line[..at];
    let named = before.contains('@') || before.starts_with("bash-") || before.starts_with("sh-");
    !before.is_empty() && named && !before.contains(['\'', '"', '='])
}

/// Whether `line` begins with a `$NAME` or `${NAME}`.
fn is_variable(line: &str) -> bool {
    (line.strip_prefix('$'))
        .is_some_and(|l| l.starts_with(|c: char| c == '{' || c == '_' || c.is_ascii_alphabetic()))
}

/// Whether a reader of `text` sees each of its characters where it is.
fn shows_all(text: &str) -> bool {
    let mut blank_lines = 0;
    for (n, line) in text.lines().enumerate() {
        blank_lines = if line.trim().is_empty() {
            blank_lines + 1
        } else {
            0
        };
        let mut blanks = 0;
        let mut inside = false;
        for (at, c) in line.chars().enumerate() {
            let blank = c == ' ' || c == '\t';
            blanks = if blank { blanks + 1 } else { 0 };
            inside |= blanks > MAX_BLANKS;
            if at >= MAX_LINE || hidden(c) || (inside && !blank) {
                return false;
            }
        }
        if n >= MAX_LINES || blank_lines > MAX_BLANK_LINES {
            return false;
        }
    }
    // `lines` takes a carriage return before a line break for part of it.
    !text.contains('\r')
}

/// Whether `c` is a control character or one that draws nothing, draws as
/// a space it isn't, or changes where or how those around it are drawn.
fn hidden(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_control() && c != '\t';
    }
    c.is_control()
        || c.is_whitespace()
        || matches!(c,
            // Invisible: joiners, marks, fillers, selectors and tags.
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
            | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffd}' | '\u{13430}'..='\u{1345f}'
            | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
            // Marks drawn over the character before them.
            | '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}'
            | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}'
            | '\u{fe20}'..='\u{fe2f}'
            // Without a glyph of their own.
            | '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{10ffff}'
            // Written from right to left.
            | '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}'
            | '\u{fe70}'..='\u{fefe}' | '\u{10800}'..='\u{10fff}'
            | '\u{1e800}'..='\u{1efff}')
}

/// `script` without its comments; `None` if the shell would read on after
/// its end, or if this can't tell. Only what decides where a comment, a
/// quote or a here-document begins and ends is understood.
fn without_comments(script: &str) -> Option<String> {
    let mut out = String::with_capacity(script.len());
    // The words that end the here-documents begun on this line, and whether
    // tabs may come before them.
    let mut documents: Vec<(String, bool)> = Vec::new();
    // What is open: a quote, or the bracket that closes it.
    let mut open: Vec<char> = Vec::new();
    // The compound commands open, by the word that ends each.
    let mut blocks: Vec<&str> = Vec::new();
    let mut word = String::new();
    // A word here is a command's name or a word of the shell's.
    let mut command = true;
    // The last thing read is an operator that a command has to follow.
    let mut unfinished = false;
    let mut chars = script.chars().peekable();
    loop {
        let c = chars.next();
        let quote = open
            .last()
            .copied()
            .filter(|q| matches!(q, '\'' | '"' | '`'));
        if let (Some(q), Some(c)) = (quote, c) {
            out.push(c);
            match c {
                '\\' if q != '\'' => out.push(chars.next()?),
                // Quotes inside a substitution inside quotes.
                '(' if q == '"' && out.ends_with("$(") => {
                    open.push(')');
                    command = true;
                }
                c if c == q => {
                    open.pop();
                }
                _ => {}
            }
            continue;
        }
        let ends_word = c.is_none_or(|c| {
            c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>')
        });
        if ends_word && !word.is_empty() {
            unfinished = false;
            if command {
                match word.as_str() {
                    "if" => blocks.push("fi"),
                    "for" | "while" | "until" | "select" => blocks.push("done"),
                    // Its patterns have brackets that nothing opens, and
                    // fish ends all of these with one word.
                    "case" | "switch" | "begin" | "function" | "end" => return None,
                    "{" => blocks.push("}"),
                    "fi" | "done" | "}" if blocks.pop() != Some(word.as_str()) => return None,
                    _ => {}
                }
                command = matches!(
                    word.as_str(),
                    "if" | "then" | "else" | "elif" | "while" | "until" | "do" | "{" | "!" | "time"
                ) || is_assignment(&word);
            }
            word.clear();
        }
        let Some(c) = c else { break };
        match c {
            '#' if word.is_empty() && !out.ends_with("$") && !out.ends_with("${") => {
                while chars.next_if(|c| *c != '\n').is_some() {}
                let kept = out.trim_end_matches([' ', '\t']).len();
                out.truncate(kept);
                // A line that was only a comment goes whole.
                if (out.is_empty() || out.ends_with('\n')) && documents.is_empty() {
                    chars.next();
                }
                continue;
            }
            '\\' => {
                out.push(c);
                let next = chars.next()?;
                out.push(next);
                if next != '\n' {
                    word.push(next);
                } else if chars.peek().is_none() {
                    return None;
                }
                continue;
            }
            '\'' | '"' | '`' => {
                open.push(c);
                word.push(c);
            }
            '(' => {
                open.push(')');
                command = true;
            }
            '{' if out.ends_with('$') => open.push('}'),
            ')' => {
                if open.pop() != Some(')') {
                    return None;
                }
                // `f() {` begins a function's body.
                command = out.ends_with('(');
                unfinished = false;
                // The word it is part of may go on.
                if !command {
                    word.push(c);
                }
            }
            '}' if open.last() == Some(&'}') => {
                open.pop();
                word.push(c);
            }
            '<' if chars.peek() == Some(&'<') => {
                out.push(c);
                out.extend(chars.next());
                if chars.peek() == Some(&'<') {
                    out.extend(chars.next());
                    continue;
                }
                // Inside `$((` it shifts.
                if !open.is_empty() {
                    return None;
                }
                let tabs = chars.next_if_eq(&'-').inspect(|c| out.push(*c)).is_some();
                while let Some(c) = chars.next_if(|c| matches!(c, ' ' | '\t')) {
                    out.push(c);
                }
                let mut end = String::new();
                while let Some(c) = chars.next_if(|c| !c.is_whitespace() && !";&|<>()".contains(*c))
                {
                    out.push(c);
                    end.push(c);
                }
                let plain = end.trim_matches(['\'', '"']);
                if plain.is_empty() || !plain.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    return None;
                }
                documents.push((plain.to_owned(), tabs));
                continue;
            }
            ';' | '&' | '|' => {
                command = true;
                // `>&2` and `&>file` aren't followed by a command.
                let pair = out.ends_with(c);
                unfinished = c == '|' || (c == '&' && pair);
            }
            '\n' => {
                out.push(c);
                if !unfinished {
                    command = true;
                }
                for (end, tabs) in documents.drain(..) {
                    loop {
                        // The document has to end before the text does.
                        chars.peek()?;
                        let mut line = String::new();
                        while let Some(c) = chars.next_if(|c| *c != '\n') {
                            line.push(c);
                        }
                        out.push_str(&line);
                        out.extend(chars.next());
                        let line = if tabs {
                            line.trim_start_matches('\t')
                        } else {
                            &line
                        };
                        if line == end {
                            break;
                        }
                    }
                }
                continue;
            }
            c if c.is_whitespace() || matches!(c, '<' | '>') => {}
            c => word.push(c),
        }
        out.push(c);
    }
    let whole = open.is_empty() && blocks.is_empty() && documents.is_empty() && !unfinished;
    whole.then_some(out)
}

/// Whether `word` sets a variable for the command after it.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The commands typed at the `$ ` prompts of a terminal transcript,
/// without the prompts and the output. `None` if `text` isn't one, or if a
/// command goes on over lines that can't be told from output.
fn typed(text: &str) -> Option<String> {
    let mut lines = text.lines();
    let first = (text.lines()).find(|l| !l.trim().is_empty() && !l.starts_with('#'))?;
    if !first.starts_with("$ ") {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    while let Some(line) = lines.next() {
        let Some(mut command) = line.strip_prefix("$ ") else {
            continue;
        };
        let from = out.len();
        out.push(command);
        // The line after a backslash is the command's, after a `> ` prompt
        // where the shell showed one.
        while ends_in_backslash(command) {
            let next = lines.next()?;
            command = next.strip_prefix("> ").unwrap_or(next);
            out.push(command);
        }
        if goes_on(&out[from..].join("\n")) {
            return None;
        }
    }
    Some(out.join("\n"))
}

fn ends_in_backslash(line: &str) -> bool {
    (line.len() - line.trim_end_matches('\\').len()) % 2 == 1
}

/// Whether the shell may read more lines after `command`: a quote or
/// bracket is open, a here-document or compound command begins, or an
/// operator ends it. Says so too often rather than too seldom.
fn goes_on(command: &str) -> bool {
    let mut quote = None;
    let mut depth = 0i32;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some('\''), '\'') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => {
                chars.next();
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(c),
            (None, '(' | '{' | '[') => depth += 1,
            (None, ')' | '}' | ']') => depth -= 1,
            _ => {}
        }
    }
    let compound = |word| matches!(word, "if" | "for" | "while" | "until" | "case" | "select");
    let closes = |word| matches!(word, "fi" | "done" | "esac");
    let words = || command.split(|c: char| c.is_whitespace() || c == ';');
    quote.is_some()
        || depth != 0
        || command.contains("<<")
        || command.trim_end().ends_with(['|', '&']) && !command.trim_end().ends_with(" &")
        || words().next().is_some_and(compound) && !words().any(closes)
}

#[cfg(test)]
mod tests {
    use super::{last_command, to_run};

    fn last(markdown: &str) -> Option<String> {
        last_command(markdown, false)
    }

    fn console(text: &str) -> String {
        last(&format!("```console\n{text}\n```")).unwrap()
    }

    #[test]
    fn the_last_shell_block_is_taken_past_others_after_it() {
        let reply = "```sh\none\n```\n\n- then\n  ```Bash title=x\n  two \\\n    --flag\n  ```\n\n\
                     ```rust\nfn main() {}\n```\n\n```\noutput\n```\n\n    indented\n";
        assert_eq!(last(reply).as_deref(), Some("two \\\n  --flag"));
    }

    #[test]
    fn no_shell_block_is_no_command() {
        assert_eq!(last("Run `ls`."), None);
        assert_eq!(last("```\nls\n```\n```json\n{}\n```\n```sh\n\n```"), None);
        // One inside a draft is the draft's.
        assert_eq!(last("```markdown\n```sh\nls\n```\n```"), None);
    }

    #[test]
    fn a_block_without_its_closing_fence_is_passed_over() {
        let reply = "~~~zsh\nls\n~~~\n\n```sh\nrm -rf build";
        for streaming in [true, false] {
            assert_eq!(last_command(reply, streaming).as_deref(), Some("ls"));
            let closed = format!("{reply}/x\n```");
            let command = last_command(&closed, streaming);
            assert_eq!(command.as_deref(), Some("rm -rf build/x"));
        }
    }

    #[test]
    fn blank_lines_at_the_end_are_dropped() {
        assert_eq!(last("```sh\nls\n\n\n```").as_deref(), Some("ls"));
    }

    #[test]
    fn a_transcript_is_cut_to_what_was_typed() {
        assert_eq!(console("$ ls\na  b\n\n$ pwd\n/tmp"), "ls\npwd");
        assert_eq!(console("# list\n$ ls -a\n> pkg@1 build"), "ls -a");
        assert_eq!(
            console("$ a \\\n> --b \\\n  --c\nout"),
            "a \\\n--b \\\n  --c"
        );
        assert_eq!(console("$ serve &\n[1] 42"), "serve &");
        assert_eq!(
            console("$ for f in *; do echo $f; done\na"),
            "for f in *; do echo $f; done"
        );
    }

    #[test]
    fn a_transcript_that_cant_be_told_apart_stays_whole() {
        for text in [
            "ls\n$ pwd",
            "$ cat <<EOF\nhi\nEOF",
            "$ echo \"a\nb\"",
            "$ a |\nb",
            "$ a &&\nb",
            "$ for f in *\ndo ls\ndone",
            "$ f() {\nls\n}",
            "$ a \\",
        ] {
            assert_eq!(console(text), text);
        }
    }

    fn sh(text: &str) -> Option<String> {
        to_run("bash", text)
    }

    #[test]
    fn a_shell_block_runs_as_it_shows() {
        for text in [
            "ls",
            "cd web && npm install\nnpm run dev",
            "docker run \\\n  -p 80:80 \\\n  nginx",
            "cat > a.txt <<'EOF'\n# kept\nit's $HOME\nEOF\ncat a.txt",
            "cat <<-END | sort\n\tb\n\tEND",
            "for f in *.rs; do\n  echo \"$f\"\ndone",
            "if [ -f a ]; then\n  cat a\nelse\n  touch a\nfi",
            "while read -r l; do echo \"$l\"; done < a",
            "git commit -m \"one\n\ntwo # three\"",
            "echo $(date +%s) ${#a} a#b $((1 + 2)) \"$(echo \"a b\")\"",
            "f() {\n  ls\n}\nf",
            "a |\n  b &&\n  c",
            "$HOME/bin/x --v",
            "$(which python3) -V",
            "sleep 9 &",
            "make 2>&1 >/dev/null",
            "grep x <<< \"$a\"",
            "echo 'größe ✓ 日本'",
            "ssh root@host 'ls'",
        ] {
            assert_eq!(sh(text).as_deref(), Some(text));
        }
        assert_eq!(sh("\n\nls\n\n").as_deref(), Some("ls"));
    }

    #[test]
    fn comments_are_left_out() {
        assert_eq!(
            sh("# don't skip\nnpm i   # it's needed\n\n  # then\nnpm test").as_deref(),
            Some("npm i\n\nnpm test")
        );
        assert_eq!(
            sh("for f in *; do\n  # each\n  ls $f\ndone").as_deref(),
            Some("for f in *; do\n  ls $f\ndone")
        );
        assert_eq!(sh("# nothing"), None);
    }

    #[test]
    fn of_a_transcript_only_the_commands_run() {
        for lang in ["bash", "console"] {
            let text = "$ ls  # all\na  b\n$ cat \\\n> a\nrm -rf b";
            assert_eq!(to_run(lang, text).as_deref(), Some("ls\ncat \\\na"));
        }
    }

    #[test]
    fn what_cant_be_told_apart_doesnt_run() {
        for text in [
            "ls\na b\n$ pwd",
            "$ cat <<EOF\nhi\nEOF",
            "% ls",
            "❯ ls",
            "> ls",
            "$",
            "me@host:~/code$ ls",
            "[me@host code]# ls",
            "bash-5.2$ ls",
        ] {
            assert_eq!(sh(text), None, "{text}");
        }
        assert_eq!(to_run("console", "ls\na  b"), None);
        for lang in ["", "json", "powershell", "bat", "nu", "tcsh"] {
            assert_eq!(to_run(lang, "ls"), None, "{lang}");
        }
    }

    #[test]
    fn what_the_shell_would_wait_after_doesnt_run() {
        for text in [
            "echo 'a",
            "echo \"a",
            "echo `a",
            "ls \\",
            "ls \\\n",
            "ls &&",
            "ls |",
            "(ls",
            "ls)",
            "cat <<EOF\nhi",
            "cat <<EOF\nhi\n EOF",
            "for f in *; do ls",
            "if true; then ls",
            "f() {\n  ls",
            "done",
        ] {
            assert_eq!(sh(text), None, "{text}");
        }
    }

    #[test]
    fn what_the_reader_cant_see_doesnt_run() {
        for hidden in [
            "\u{1b}",
            "\u{1b}[201~",
            "\u{9b}",
            "\u{7}",
            "\u{8}",
            "\u{3}",
            "\u{0}",
            "\u{7f}",
            "\r",
            "\u{a0}",
            "\u{3000}",
            "\u{200b}",
            "\u{200d}",
            "\u{202e}",
            "\u{2066}",
            "\u{2028}",
            "\u{feff}",
            "\u{ad}",
            "\u{fe0f}",
            "\u{e0041}",
            "\u{3164}",
            "\u{2800}",
            "\u{301}",
            "\u{5d0}",
            "\u{627}",
            "\u{e000}",
        ] {
            let text = format!("echo a{hidden}b");
            assert_eq!(sh(&text), None, "{hidden:?}");
            assert_eq!(sh(&format!("# {hidden}\nls")), None, "{hidden:?}");
        }
        assert_eq!(sh("ls\r\npwd"), None);
        assert_eq!(sh(&format!("echo {}", "x".repeat(600))), None);
        assert_eq!(sh(&format!("ls{}; rm a", " ".repeat(60))), None);
        assert_eq!(sh(&format!("ls{}rm a", "\n".repeat(30))), None);
        assert_eq!(sh(&"ls\n".repeat(300)), None);
    }
}
