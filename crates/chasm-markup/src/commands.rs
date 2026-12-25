//! The shell commands a reply gives its reader to run.
//!
//! Only a fenced block that names a shell counts. One with no language is
//! more often output, a diagram or a message than a command, so it doesn't.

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
    let lang = info
        .trim_start()
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
        .next()
        .unwrap_or("");
    SHELLS.iter().any(|s| s.eq_ignore_ascii_case(lang))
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
    use super::last_command;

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
}
