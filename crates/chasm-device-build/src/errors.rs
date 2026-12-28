//! What went wrong in a build, out of what `xcodebuild` says: each error
//! once, with what explains it.

use std::collections::BTreeSet;
use std::ops::Range;

/// Notes told of one error. A call that fits no overload has one for each.
const NOTES: usize = 4;
/// Lines told of one error.
const LINES: usize = 40;
/// Characters told of one line. Some hold a whole command.
const WIDTH: usize = 600;
/// Length of all that is told, unless the first error alone is longer.
const LENGTH: usize = 12_000;

/// One error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Error {
    /// It in one line.
    pub head: String,
    /// It with its notes, its code and what else is said of it.
    lines: Vec<String>,
    /// It is only the output of a command that failed: nothing in it is said
    /// to be an error.
    pub only_output: bool,
}

impl Error {
    pub fn mentions(&self, what: &str) -> bool {
        self.lines.iter().any(|l| l.contains(what))
    }

    /// It as it is told, of no more than a certain length.
    fn told(&self) -> String {
        if self.head.starts_with(SCRIPT) {
            // What a script says last tells why it ended.
            let before = (self.lines.len() - 1).saturating_sub(LINES);
            let mut told = vec![narrow(&self.lines[0])];
            told.extend((before > 0).then(|| format!("({before} lines before)")));
            told.extend(self.lines[1 + before..].iter().map(|l| narrow(l)));
            return told.join("\n");
        }
        let lines: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        let mut told: Vec<String> = few_notes(&lines).iter().map(|l| narrow(l)).collect();
        if told.len() > LINES {
            let symbol = |l: &String| l.ends_with(" referenced from:");
            // Not between a symbol and who refers to it.
            let last = told[..=LINES].iter().rposition(symbol).filter(|at| *at > 1);
            let rest = told.split_off(last.unwrap_or(LINES));
            told.push(match rest.iter().filter(|l| symbol(l)).count() {
                0 => format!("({} more lines)", rest.len()),
                more => format!("({more} more symbol{})", s(more)),
            });
        }
        told.join("\n")
    }
}

/// Errors as they are told: whole ones, as many as fit.
pub(crate) fn told(errors: &[Error]) -> String {
    let mut told = String::new();
    for (at, error) in errors.iter().enumerate() {
        let next = error.told();
        if at > 0 {
            if told.len() + next.len() > LENGTH {
                let more = errors.len() - at;
                told.push_str(&format!("\n\n{more} more error{}", s(more)));
                break;
            }
            told.push_str("\n\n");
        }
        told.push_str(&next);
    }
    told
}

fn s(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// What a line starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Error,
    /// What the linker misses or has twice, and who refers to it.
    Symbols,
    /// A warning, a command, or what is said of the build itself.
    Other,
}

/// The errors of a build that failed.
pub(crate) fn errors(log: &str) -> Vec<Error> {
    let failed = log.rsplit_once("\nThe following build commands failed:");
    let (log, failed) = failed.unwrap_or((log, ""));
    let lines: Vec<&str> = log.lines().collect();
    // By the line where each is, and what it is known by.
    let mut found: Vec<(usize, String, Error)> = Vec::new();
    let mut vague = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let Some(start) = start(lines[at]) else {
            at += 1;
            continue;
        };
        let end = end(&lines, at, start);
        let mut head = lines[at].trim().to_owned();
        let known_by = match start {
            Start::Symbols => lines[at..end].join("\n"),
            _ => head.clone(),
        };
        if start == Start::Symbols
            && let Some(first) = lines[at..end].get(1)
        {
            head = format!("{head} {}", first.trim());
        }
        if start != Start::Other {
            let error = Error {
                head,
                lines: whole(&lines, at..end),
                only_output: false,
            };
            let to = if only_repeats(lines[at]) {
                &mut vague
            } else {
                &mut found
            };
            to.push((at, known_by, error));
        }
        at = end;
    }
    for (range, error) in outputs(&lines, failed) {
        // Of a script's output, what it says last is told as it is.
        let shown = range.end - range.len().min(LINES)..range.end;
        if error.head.starts_with(SCRIPT) {
            found.retain(|(at, ..)| !shown.contains(at));
        } else if found.iter().any(|(at, ..)| range.contains(at)) {
            continue;
        }
        found.push((shown.start, error.lines.join("\n"), error));
    }
    if found.is_empty() {
        found = vague;
    }
    found.sort_by_key(|(at, ..)| *at);
    let mut seen = BTreeSet::new();
    (found.into_iter())
        .filter(|(_, known_by, _)| seen.insert(known_by.clone()))
        .map(|(.., error)| error)
        .collect()
}

/// Whether a line is code with its number, or drawn below such a line.
fn drawn(line: &str) -> bool {
    let rest = line.trim_start();
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.trim_start().starts_with(['|', '`'])
}

/// Whether a line only points at the one above it.
fn points(line: &str) -> bool {
    line.contains(['^', '~']) && line.chars().all(|c| " \t^~".contains(c))
}

/// Whether a line begins with what is of a kind, as in `A.swift:1:2: note: `.
/// What an error says may have the words of another kind in it.
fn says(line: &str, kind: &str) -> bool {
    let mut before = line.match_indices(kind).map(|(at, _)| &line[..at]);
    before.any(|b| b.trim().is_empty() || b.ends_with(": ") && !b.contains("error: "))
}

/// Whether a line leads to the file that the next error or note is about.
fn leads(line: &str) -> bool {
    [
        "In file included from ",
        "In module '",
        "While building module '",
    ]
    .iter()
    .any(|l| line.starts_with(l))
}

/// Whether a line is about a file that comes with Xcode.
fn of_xcode(line: &str) -> bool {
    line.contains(".sdk/") || line.contains(".xctoolchain/")
}

fn start(line: &str) -> Option<Start> {
    if drawn(line) {
        return None;
    }
    if says(line, "warning: ") || says(line, "remark: ") {
        return Some(Start::Other);
    }
    if says(line, "note: ") {
        return is_command(line).then_some(Start::Other);
    }
    // The linker doesn't say that what it says is an error.
    let linker = line.starts_with("ld: ") || line.contains(": ld: ");
    if linker || says(line, "error: ") || says(line, "fatal error: ") {
        return Some(Start::Error);
    }
    if line.starts_with("Undefined symbols") || line.starts_with("duplicate symbol ") {
        return Some(Start::Symbols);
    }
    let own = ["Failed frontend command:", "/* com.apple.", "** BUILD "];
    let other = is_command(line)
        || is_failure(line)
        || own.iter().any(|s| line.starts_with(s))
        || line.ends_with(" generated.");
    other.then_some(Start::Other)
}

/// Whether a line names a command, or is what the build says of a target.
fn is_command(line: &str) -> bool {
    let of_target = line.contains("(in target '") && line.ends_with("')");
    !line.starts_with(char::is_whitespace) && (of_target || line.starts_with("PruneExplicit"))
}

/// Whether a line only tells that a command failed.
fn is_failure(line: &str) -> bool {
    line.starts_with("Command ") && line.ends_with(" failed with a nonzero exit code")
}

/// Whether an error only says that there was one.
fn only_repeats(line: &str) -> bool {
    line.contains("linker command failed with exit code")
        || line.contains("ld: symbol(s) not found")
        || line.contains("fatal error: too many errors emitted")
        || (line.contains("ld: ") && line.contains(" duplicate symbol"))
}

/// The line after what starts at `at`.
fn end(lines: &[&str], at: usize, start: Start) -> usize {
    let ends = |at: usize| {
        let (line, next) = (lines[at], lines.get(at + 1).copied().unwrap_or_default());
        if start == Start::Symbols {
            return !line.starts_with(char::is_whitespace);
        }
        // Code can be empty, or read like an error.
        if points(next) {
            return false;
        }
        // Notes about another file stand apart.
        let blank =
            line.trim().is_empty() && !(says(next, "note: ") && !next.starts_with("note: "));
        blank || self::start(line).is_some()
    };
    let has_paragraphs = lines[at].starts_with("xcodebuild: error: ");
    let has_output = lines[at].ends_with("standard output was:");
    let ends = |at: usize| {
        if has_paragraphs {
            self::start(lines[at]) == Some(Start::Other)
                || lines[at].starts_with("xcodebuild: ")
                || lines[at].contains(" xcodebuild[")
        } else if has_output {
            lines[at - 1].starts_with("</plist>") || self::start(lines[at]).is_some()
        } else {
            ends(at)
        }
    };
    (at + 1..lines.len())
        .find(|at| ends(*at))
        .unwrap_or(lines.len())
}

/// The lines of an error, and those before it that lead to its file.
fn whole(lines: &[&str], range: Range<usize>) -> Vec<String> {
    let led = lines[..range.start].iter().rev().take_while(|l| leads(l));
    let led = lines[range.start - led.count()..range.start].iter();
    let mut whole: Vec<String> = (led.filter(|l| !of_xcode(l)))
        .map(|l| (*l).to_owned())
        .collect();
    let mut in_plist = false;
    for line in &lines[range] {
        in_plist |= line.starts_with("<?xml");
        let value = line.trim().strip_prefix("<string>");
        if !in_plist && !leads(line) {
            whole.push((*line).to_owned());
        } else if let Some(value) = value.filter(|_| in_plist) {
            whole.push(format!("  {}", value.trim_end_matches("</string>")));
        }
    }
    whole.dedup_by(|a, b| a.trim().is_empty() && b.trim().is_empty());
    while whole.last().is_some_and(|l| l.trim().is_empty()) {
        whole.pop();
    }
    whole
}

const SCRIPT: &str = "The script phase ";

/// What the commands that failed wrote, if they say no more than that, and
/// all that scripts wrote. With the lines where it is.
fn outputs(lines: &[&str], failed: &str) -> Vec<(Range<usize>, Error)> {
    let mut outputs = Vec::new();
    for command in failed.lines().map(str::trim).filter(|l| is_command(l)) {
        let Some(at) = lines.iter().position(|l| *l == command) else {
            continue;
        };
        let (kind, rest) = command.split_once(' ').unwrap_or((command, ""));
        let is_script = kind == "PhaseScriptExecution";
        let rest_of_log = &lines[at + 1..];
        // A script can run builds of its own.
        let other =
            |l: &&str| l.starts_with("PhaseScriptExecution ") || !is_script && is_command(l);
        let other = rest_of_log
            .iter()
            .position(other)
            .unwrap_or(rest_of_log.len());
        let failure = format!("Command {kind} failed with a nonzero exit code");
        let failure = rest_of_log[..other].iter().position(|l| *l == failure);
        let len = match failure {
            Some(failure) => failure,
            None if is_script => (rest_of_log.iter())
                .position(|l| is_command(l))
                .unwrap_or(rest_of_log.len()),
            None => continue,
        };
        let wrote = &rest_of_log[..len];
        // First stands what is run, with the environment.
        let shell = |l: &&str| l.starts_with("    /") && l.contains(" -c ");
        let shell = wrote.iter().position(shell).filter(|_| is_script);
        let echoed = shell.map_or_else(
            || wrote.iter().take_while(|l| l.starts_with("    ")).count(),
            |shell| shell + 1,
        );
        let mut wrote = &wrote[echoed..];
        while let Some((last, before)) = wrote.split_last()
            && last.trim().is_empty()
        {
            wrote = before;
        }
        if wrote.is_empty() && !is_script {
            continue;
        }
        let head = if is_script {
            format!("{SCRIPT}\"{}\" failed", script_name(rest))
        } else {
            format!("{kind} failed")
        };
        let first = if wrote.is_empty() {
            " and said nothing"
        } else {
            ":"
        };
        let mut whole = vec![format!("{head}{first}")];
        whole.extend(wrote.iter().map(|l| (*l).to_owned()));
        let from = at + 1 + echoed;
        let error = Error {
            head,
            lines: whole,
            only_output: !wrote.iter().any(|l| start(l) == Some(Start::Error)),
        };
        outputs.push((from..from + wrote.len(), error));
    }
    outputs
}

/// The name of a script phase, of `Lint\ code /path/Script-1.sh (in target …`.
fn script_name(of: &str) -> String {
    let mut ends = of.match_indices(" /").map(|(at, _)| &of[..at]);
    let name = ends.find(|name| !name.ends_with('\\'));
    name.unwrap_or(of).replace('\\', "")
}

/// Leaves out notes beyond the first few, and the code that is only there for
/// them. Those about files of Xcode's go first.
fn few_notes(lines: &[&str]) -> Vec<String> {
    let owned = |lines: &[&str]| lines.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
    let is_header = |at: &usize| !drawn(lines[*at]) && says(lines[*at], "note: ");
    let headers: Vec<usize> = (0..lines.len()).filter(is_header).collect();
    // What belongs to the error itself can have notes drawn into its code.
    let own = &lines[..headers.first().copied().unwrap_or(lines.len())];
    let is_drawn = |at: &usize| drawn(own[*at]) && own[*at].contains("- note: ");
    let into_code: Vec<usize> = (0..own.len()).filter(is_drawn).collect();
    let dropped = &into_code[into_code.len().min(NOTES)..];
    let mut told = Vec::new();
    if dropped.is_empty() {
        told = owned(own);
    } else {
        let mark = |at: usize| drawn(own[at]) && own[at].trim_start().starts_with(['|', '`']);
        let mut gap = false;
        for (at, line) in own.iter().enumerate() {
            let mut near = at.saturating_sub(2)..(at + 3).min(own.len());
            let shown = !drawn(line) || near.any(|at| mark(at) && !dropped.contains(&at));
            if dropped.contains(&at) || !shown || line.trim() == ":" {
                gap = true;
                continue;
            }
            if std::mem::take(&mut gap) {
                told.push("   :".into());
            }
            told.push((*line).to_owned());
        }
    }
    let ends = headers.iter().skip(1).copied().chain([lines.len()]);
    let mut notes: Vec<&[&str]> = (headers.iter().zip(ends))
        .map(|(from, to)| &lines[*from..to])
        .collect();
    let mut ranked: Vec<usize> = (0..notes.len()).collect();
    ranked.sort_by_key(|at| of_xcode(notes[*at][0]));
    ranked.truncate(NOTES.saturating_sub(into_code.len()));
    let more = dropped.len() + notes.len() - ranked.len();
    let mut at = 0..;
    notes.retain(|_| at.next().is_some_and(|at| ranked.contains(&at)));
    told.extend(notes.into_iter().flat_map(owned));
    while told.last().is_some_and(|l| l.trim().is_empty()) {
        told.pop();
    }
    if more > 0 {
        told.push(format!("({more} more note{})", s(more)));
    }
    told
}

fn narrow(line: &str) -> String {
    match line.char_indices().nth(WIDTH) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    /// Each `tests/errors/NAME.in` is from a build with Xcode 27.3 that failed,
    /// and `NAME.txt` is what is told of it. `scripts/bless` writes the latter.
    #[test]
    fn errors_are_told_whole_and_once() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/errors");
        let mut logs = 0;
        for entry in fs::read_dir(dir).unwrap() {
            let log = entry.unwrap().path();
            if log.extension().is_none_or(|e| e != "in") {
                continue;
            }
            logs += 1;
            let is = told(&errors(&fs::read_to_string(&log).unwrap())) + "\n";
            let told = log.with_extension("txt");
            if std::env::var_os("CHASM_BLESS").is_some() {
                fs::write(&told, &is).unwrap();
            }
            let expected = fs::read_to_string(&told).unwrap_or_default();
            assert_eq!(is, expected, "{}", log.display());
        }
        assert!(logs > 10);
    }

    #[test]
    fn as_many_errors_are_told_as_fit() {
        let log: String = (1..=500)
            .map(|n| format!("/w/A.swift:{n}:1: error: number {n}\nlet a{n} = {n}\n    ^\n"))
            .collect();
        let told = told(&errors(&log));
        assert!(told.len() < LENGTH + 100);
        let (whole, rest) = told.rsplit_once("\n\n").unwrap();
        assert!(whole.ends_with("\n    ^"), "{whole}");
        let count = whole.matches("error: ").count();
        assert_eq!(rest, format!("{} more errors", 500 - count));
    }

    #[test]
    fn a_long_list_of_symbols_ends_after_one() {
        let mut log = "Undefined symbols for architecture arm64:\n".to_owned();
        for n in 0..30 {
            log.push_str(&format!(
                "  \"_f{n}\", referenced from:\n      _g{n} in A.o\n"
            ));
        }
        let errors = errors(&log);
        let told = told(&errors);
        assert!(
            told.ends_with("      _g18 in A.o\n(11 more symbols)"),
            "{told}"
        );
        // What isn't told is still known.
        assert!(errors[0].mentions("_f29"));
        assert_eq!(
            errors[0].head,
            "Undefined symbols for architecture arm64: \"_f0\", referenced from:"
        );
    }

    #[test]
    fn a_label_in_a_message_starts_no_error() {
        let log = "/w/A.swift:1:1: error: no conformance\nstruct A: B\n       ^\n\
            /w/B.swift:2:3: note: requires 'f(error:)' with type '(error: String) -> ()'\n\
            \x20   func f(error: String)\n         ^\n";
        let errors = errors(log);
        assert_eq!(errors.len(), 1);
        assert_eq!(told(&errors), log.trim_end());

        let log = "error: the package says: warning: no such product\n";
        assert_eq!(told(&self::errors(log)), log.trim_end());
    }

    #[test]
    fn of_a_script_the_end_is_told() {
        let command =
            "PhaseScriptExecution Lint\\ /\\ Check /d/S.sh (in target 'App' from project 'App')";
        let lines: String = (1..=50).map(|n| format!("line {n}\n")).collect();
        // It runs a build of its own.
        let log = format!(
            "{command}\n    export TOKEN\\=secret\n    /bin/zsh -c /d/S.sh\n\
             CompileC x.o (in target 'Kit' from project 'Kit')\n{lines}\
             Command PhaseScriptExecution failed with a nonzero exit code\n\n\
             The following build commands failed:\n\t{command}\n(1 failure)\n"
        );
        let errors = errors(&log);
        assert!(errors.len() == 1 && errors[0].only_output);
        let told = told(&errors);
        let start = "The script phase \"Lint / Check\" failed:\n(11 lines before)\nline 11\n";
        assert!(told.starts_with(start), "{told}");
        assert!(told.ends_with("line 50") && !told.contains("secret"));
    }

    #[test]
    fn a_command_that_names_no_error_is_told_with_its_output() {
        let command = "CodeSign /d/App.app (in target 'App' from project 'App')";
        let log = format!(
            "{command}\n    cd /w\n    /usr/bin/codesign /d/App.app\n\
             /d/App.app: resource fork not allowed\n\
             Command CodeSign failed with a nonzero exit code\n\n\
             The following build commands failed:\n\t{command}\n(1 failure)\n"
        );
        assert_eq!(
            told(&errors(&log)),
            "CodeSign failed:\n/d/App.app: resource fork not allowed"
        );
    }
}
