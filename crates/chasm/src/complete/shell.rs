//! The script each shell sources, and the form it reads candidates in.
//!
//! bash and zsh get scripts of chasm's own. clap_complete's hand bash's
//! words over as readline splits them, at `=` and `:` too, and insert
//! values without quoting them, so `--harness=cl`, `project:agent` and a
//! name with a space don't complete; its zsh script passes words on with
//! the quotes typed around them.
//!
//! A shell keeps the script it sourced while chasm is updated under it, so
//! what a script passes and reads can only be added to.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

use clap::Command;
use clap_complete::env::{self as upstream, CompleteEnv, EnvCompleter, Shells};

use super::Offer;

/// A shell `chasm completions` has a script for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ShellName {
    Bash,
    Zsh,
    Fish,
    #[value(name = "powershell")]
    PowerShell,
    Elvish,
}

const SHELLS: Shells<'static> = Shells(&[
    &ShellName::Bash,
    &ShellName::Zsh,
    &ShellName::Fish,
    &ShellName::PowerShell,
    &ShellName::Elvish,
]);

/// The variable that has chasm complete, naming the shell.
const VAR: &str = "COMPLETE";

const BASH: &str = r#"FUNC() {
    COMPREPLY=()
    local line
    while IFS= read -r line; do
        COMPREPLY+=("$line")
    done < <(
        VAR=bash \
            _CHASM_LINE="$COMP_LINE" _CHASM_POINT="$COMP_POINT" _CHASM_WORD="$2" \
            _CHASM_TYPE="$COMP_TYPE" _CHASM_COLUMNS="${COLUMNS-}" \
            COMPLETER -- "${COMP_WORDS[@]:0:COMP_CWORD+1}" 2>/dev/null
    )
}
complete -o nospace -o nosort -F FUNC BIN 2>/dev/null ||
    complete -o nospace -F FUNC BIN
"#;

// Each line is a `_describe` entry after a `d` for a directory, which takes
// a slash rather than a space after it, or a `v`. `~/` is moved out of the
// word, since a match with it would be inserted quoted.
const ZSH: &str = r#"#compdef BIN
FUNC() {
    local word=$PREFIX tilde= line
    [[ -n $QIPREFIX ]] || word=${(Q)PREFIX}
    if [[ -z $QIPREFIX && $PREFIX == '~/'* ]]; then
        tilde='~/'
        compset -P '\~/'
    fi
    local -a dirs=() others=()
    for line in "${(@f)$(
        VAR=zsh COMPLETER -- "${(@Q)words[1,CURRENT-1]}" "$word" 2>/dev/null
    )}"; do
        case $line in
            d*) dirs+=("${${line#d}#$tilde}") ;;
            v*) others+=("${${line#v}#$tilde}") ;;
        esac
    done
    local found=1
    (( $#dirs )) && _describe -V 'values' dirs -S / -r '/' && found=0
    (( $#others )) && _describe -V 'values' others && found=0
    return found
}
if [[ $funcstack[1] == FUNC ]]; then
    FUNC "$@"
else
    compdef FUNC BIN
fi
"#;

const FISH: &str = r#"complete --keep-order --exclusive --command BIN --arguments "(VAR=fish COMPLETER -- (commandline --current-process --tokenize --cut-at-cursor) (commandline --current-token --cut-at-cursor))"
"#;

/// Completion for `command` in every shell, asked for through [`VAR`].
pub fn complete_env(command: fn() -> Command) -> CompleteEnv<'static, fn() -> Command> {
    CompleteEnv::with_factory(command)
        .var(VAR)
        .bin(bin())
        .shells(SHELLS)
}

/// The name this chasm was run by, which its completion is for: an
/// installation on another channel has a name of its own.
fn bin() -> String {
    let arg0 = std::env::args_os().next().unwrap_or_default();
    let name = Path::new(&arg0).file_name().and_then(|n| n.to_str());
    let name = name.unwrap_or("chasm");
    name.strip_suffix(".exe").unwrap_or(name).to_owned()
}

/// The script for `shell`.
pub fn script(shell: ShellName) -> io::Result<Vec<u8>> {
    // As `CompleteEnv` names the binary: from PATH, unless it was run by a
    // path.
    let arg0 = std::env::args_os().next().unwrap_or_default();
    let mut completer = std::path::PathBuf::from(arg0);
    if completer.components().count() > 1 {
        completer = std::path::absolute(completer)?;
    }
    let mut out = Vec::new();
    let completer = completer.to_string_lossy();
    shell.write_registration(VAR, "chasm", &bin(), &completer, &mut out)?;
    Ok(out)
}

impl ShellName {
    fn upstream(self) -> &'static dyn EnvCompleter {
        match self {
            Self::Bash => &upstream::Bash,
            Self::Zsh => &upstream::Zsh,
            Self::Fish => &upstream::Fish,
            Self::PowerShell => &upstream::Powershell,
            Self::Elvish => &upstream::Elvish,
        }
    }
}

impl EnvCompleter for ShellName {
    fn name(&self) -> &'static str {
        self.upstream().name()
    }

    fn is(&self, name: &str) -> bool {
        self.upstream().is(name)
    }

    fn write_registration(
        &self,
        var: &str,
        name: &str,
        bin: &str,
        completer: &str,
        out: &mut dyn Write,
    ) -> io::Result<()> {
        let script = match self {
            Self::Bash => BASH,
            Self::Zsh => ZSH,
            Self::Fish => FISH,
            _ => return (self.upstream()).write_registration(var, name, bin, completer, out),
        };
        // zsh names a file on `fpath` and the function in it alike.
        let func: String = (bin.chars())
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let completer = match self {
            Self::Fish => fish_quote_twice(completer),
            _ => quote(completer),
        };
        let script = script
            .replace("FUNC", &format!("_{func}"))
            .replace("BIN", &quote(bin))
            .replace("VAR", var)
            .replace("COMPLETER", &completer);
        out.write_all(script.as_bytes())
    }

    fn write_complete(
        &self,
        cmd: &mut Command,
        args: Vec<OsString>,
        _: Option<&Path>,
        out: &mut dyn Write,
    ) -> io::Result<()> {
        let mut words: Vec<String> = (args.into_iter())
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let lines = match self {
            Self::Bash => bash(cmd, words),
            Self::Zsh => {
                let word = words.pop().unwrap_or_default();
                super::offers(cmd, words, &word)
                    .iter()
                    .map(zsh_entry)
                    .collect()
            }
            _ => {
                let mut word = words.pop().unwrap_or_default();
                if matches!(self, Self::Fish) {
                    word = Word::read(&word).text;
                    // fish counts `NAME=value` before a command as its own.
                    let assigned = words.iter().take_while(|w| w.contains('=')).count();
                    words.drain(..assigned);
                }
                super::offers(cmd, words, &word)
                    .into_iter()
                    .map(|o| match o.help {
                        Some(help) if !matches!(self, Self::Elvish) => {
                            format!("{}\t{help}", o.value)
                        }
                        _ => o.value,
                    })
                    .collect::<Vec<_>>()
            }
        };
        for line in lines {
            writeln!(out, "{line}")?;
        }
        Ok(())
    }
}

fn zsh_entry(offer: &Offer) -> String {
    let (kind, value) = match offer.value.strip_suffix('/') {
        Some(dir) if !dir.is_empty() => ('d', dir),
        _ => ('v', offer.value.as_str()),
    };
    let value = value.replace('\\', "\\\\").replace(':', "\\:");
    match &offer.help {
        Some(help) => format!("{kind}{value}:{}", help.replace('\\', "\\\\")),
        None => format!("{kind}{value}"),
    }
}

/// `COMPREPLY`'s lines for bash's words up to the cursor's.
fn bash(cmd: &mut Command, words: Vec<String>) -> Vec<String> {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let line = var("_CHASM_LINE");
    let point = var("_CHASM_POINT").parse().unwrap_or(usize::MAX);
    let mut words = join(&line, point, words);
    let word = Word::read(&words.pop().unwrap_or_default());
    let before = words.iter().map(|w| Word::read(w).text).collect();
    let offers = super::offers(cmd, before, &word.text);
    // Readline replaces what it takes for the word: what follows the last
    // `=` or `:`, or the opening quote.
    let replaced = Word::read(&var("_CHASM_WORD")).text;
    let kept = match word.text.strip_suffix(replaced.as_str()) {
        Some(kept) => kept.len(),
        None => 0,
    };
    let typed = &word.text[..kept];
    let values: Vec<(String, &Offer)> = (offers.iter())
        .filter_map(|o| Some((bash_quote(o.value.strip_prefix(typed)?, word.quote), o)))
        .collect();
    if let [(value, _)] = values.as_slice() {
        // The registration leaves the space after a finished word to this.
        let open = word.quote.is_some() || value.ends_with(['/', '=']);
        return vec![format!("{value}{}", if open { "" } else { " " })];
    }
    // `?`, `!` and `@`: bash lists the candidates and inserts at most what
    // they all start with, so a description can follow each.
    let listing = matches!(var("_CHASM_TYPE").as_str(), "63" | "33" | "64");
    let columns = var("_CHASM_COLUMNS").parse().unwrap_or(80usize);
    let width = |s: &str| unicode_width::UnicodeWidthStr::width(s);
    let widest = values.iter().map(|(v, _)| width(v)).max().unwrap_or(0);
    values
        .iter()
        .map(|(value, offer)| match &offer.help {
            Some(help) if listing && widest + 12 < columns => {
                let room = columns - widest - 6;
                let mut help = help.clone();
                while width(&help) > room {
                    help.pop();
                }
                format!("{value}{}  ({help})", " ".repeat(widest - width(value)))
            }
            _ => value.clone(),
        })
        .collect()
}

/// bash's words up to the cursor at character `point` of `line`, with
/// those it split at `=` or `:` joined again: the ones nothing separates in
/// the line.
fn join(line: &str, point: usize, words: Vec<String>) -> Vec<String> {
    let cut = line
        .char_indices()
        .nth(point)
        .map_or(line.len(), |(i, _)| i);
    let mut rest = &line[..cut];
    let last = words.len().saturating_sub(1);
    let mut out: Vec<String> = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let start = rest.trim_start();
        let apart = start.len() < rest.len();
        let word = match i == last && word.starts_with(start) {
            // The cursor may be inside it.
            true => start,
            false => word.as_str(),
        };
        match (start.strip_prefix(word), out.last_mut()) {
            (Some(after), Some(before)) if !apart => {
                before.push_str(word);
                rest = after;
            }
            (after, _) => {
                out.push(word.to_owned());
                rest = after.unwrap_or(rest);
            }
        }
    }
    out
}

/// A word as typed, without its quoting.
#[derive(Debug, Default, PartialEq, Eq)]
struct Word {
    text: String,
    /// The quote still open at its end.
    quote: Option<char>,
}

impl Word {
    fn read(raw: &str) -> Self {
        let mut word = Self::default();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            match (word.quote, c) {
                (None, '\'' | '"') => word.quote = Some(c),
                (Some(q), _) if q == c => word.quote = None,
                (None, '\\') => word.text.extend(chars.next()),
                (Some('"'), '\\') if chars.peek().is_some_and(|n| "\"\\$`".contains(*n)) => {
                    word.text.extend(chars.next());
                }
                _ => word.text.push(c),
            }
        }
        word
    }
}

/// `value` as bash reads it back inside `quote`, or outside any.
fn bash_quote(value: &str, quote: Option<char>) -> String {
    let special = |c: char| match quote {
        Some('"') => "\"\\$`".contains(c),
        Some(_) => false,
        None => !(c.is_alphanumeric() || "-_./:=@%+,#~".contains(c)),
    };
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if quote == Some('\'') && c == '\'' {
            out.push_str(r"'\''");
            continue;
        }
        if special(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn quote(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/_-.,+:@%".contains(c);
    match !s.is_empty() && s.chars().all(plain) {
        true => s.to_owned(),
        false => format!("'{}'", s.replace('\'', r"'\''")),
    }
}

/// `s` in single quotes, for fish to read twice: in the double-quoted
/// `--arguments`, then in the command substitution there.
fn fish_quote_twice(s: &str) -> String {
    let inner = quote(s);
    if inner == s {
        return inner;
    }
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\\' => out.push_str(r"\\\\"),
            '\'' => out.push_str(r"\\'"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str(r"\$"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn bash_words_split_at_word_breaks_are_joined() {
        let joined = |line: &str, split: &[&str]| join(line, usize::MAX, words(split));
        assert_eq!(
            joined(
                "chasm agent new --harness=cl",
                &["chasm", "agent", "new", "--harness", "=", "cl"]
            ),
            ["chasm", "agent", "new", "--harness=cl"]
        );
        assert_eq!(
            joined(
                "chasm agent read a:b",
                &["chasm", "agent", "read", "a", ":", "b"]
            ),
            ["chasm", "agent", "read", "a:b"]
        );
        assert_eq!(
            joined("chasm add ", &["chasm", "add", ""]),
            ["chasm", "add", ""]
        );
        assert_eq!(
            joined("chasm add --base=", &["chasm", "add", "--base", "=", ""]),
            ["chasm", "add", "--base="]
        );
        // Only what is before the cursor counts.
        assert_eq!(
            join("chasm docs work", 13, words(&["chasm", "docs", "work"])),
            ["chasm", "docs", "wo"]
        );
    }

    #[test]
    fn a_word_is_read_without_its_quoting() {
        let read = |raw: &str| {
            let w = Word::read(raw);
            (w.text, w.quote)
        };
        assert_eq!(read(r"my\ app"), ("my app".into(), None));
        assert_eq!(read("\"my app"), ("my app".into(), Some('"')));
        assert_eq!(read("'a'\"b"), ("ab".into(), Some('"')));
        assert_eq!(bash_quote("my app", None), r"my\ app");
        assert_eq!(bash_quote("my $app", Some('"')), r"my \$app");
        assert_eq!(bash_quote("it's", Some('\'')), r"it'\''s");
    }
}
