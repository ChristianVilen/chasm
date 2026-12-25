//! Tab completion: what the user's shell asks for once it has sourced what
//! `chasm completions <shell>` prints, which is also what
//! `COMPLETE=<shell> chasm` prints.
//!
//! - [`table`] says which values each argument of the CLI takes.
//! - [`values`] looks them up: in chasmd's rows, in git, in the config.
//! - [`shell`] is the script each shell sources and the form it reads
//!   candidates in.
//!
//! Tab runs `chasm` anew each time and must leave the prompt alone, so a
//! completion prints nothing but candidates, never starts chasmd, never has
//! it reach the network or run an agent, and gives up on every lookup
//! [`WAIT`] after it began.

mod line;
mod shell;
mod table;
mod values;

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::{LazyLock, OnceLock, mpsc};
use std::time::{Duration, Instant};

use clap::{Command, ValueHint};
use clap_complete::engine::{
    ArgValueCompleter, CompletionCandidate, PathCompleter, ValueCompleter,
};

use line::Line;
use table::Values;

pub use shell::ShellName;

/// How long one Tab may spend looking values up.
const WAIT: Duration = Duration::from_millis(500);
/// Another [`WAIT`], in milliseconds, honoured only in a debug build: what is
/// found then doesn't depend on how fast the machine is.
const WAIT_ENV: &str = "CHASM_COMPLETE_WAIT_MS";
/// The longest description, in characters.
const HELP_MAX: usize = 70;
/// The ID of the candidate that marks the word as a positional's, whether
/// or not it has any others. Never offered.
const POSITIONAL: &str = "chasm::positional";

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
/// The words before the one completed, read once per process.
static LINE: OnceLock<Line> = OnceLock::new();

/// Answers the shell's own completion if it is what runs this process,
/// and exits then.
pub fn answer() {
    if std::env::var_os("COMPLETE").is_none_or(|v| v.is_empty() || v == "0") {
        return;
    }
    LazyLock::force(&STARTED);
    let completing = std::env::args_os().any(|a| a == "--");
    if completing {
        // A panic would print over the prompt.
        std::panic::set_hook(Box::new(|_| {}));
    }
    let here = std::env::current_dir().ok();
    let done = std::panic::catch_unwind(|| {
        shell::complete_env(command).try_complete(std::env::args_os(), here.as_deref())
    });
    match done {
        Ok(Ok(false)) => {}
        Ok(Err(e)) if !completing => e.exit(),
        _ => std::process::exit(0),
    }
}

/// Prints the script that turns completion on in `shell`.
pub fn print(shell: ShellName) -> anyhow::Result<()> {
    use std::io::Write as _;
    std::io::stdout().write_all(&shell::script(shell)?)?;
    Ok(())
}

/// The CLI with each argument's completer attached.
fn command() -> Command {
    attach(
        <crate::Cli as clap::CommandFactory>::command(),
        &mut Vec::new(),
    )
}

fn attach(cmd: Command, path: &mut Vec<String>) -> Command {
    let cmd = cmd.mut_args(|arg| {
        if !arg.get_action().takes_values() {
            return arg;
        }
        let positional = arg.is_positional();
        let known = (arg.get_possible_values().is_empty())
            .then(|| table::values(&path.iter().map(String::as_str).collect::<Vec<_>>(), &arg));
        match known {
            // clap completes an enum's values itself.
            None => arg,
            Some(values) => {
                arg.value_hint(ValueHint::Other)
                    .add(ArgValueCompleter::new(Completer {
                        values: values.unwrap_or(Values::Free),
                        positional,
                    }))
            }
        }
    });
    cmd.mut_subcommands(|sub| {
        path.push(sub.get_name().to_owned());
        let sub = attach(sub, path);
        path.pop();
        sub
    })
}

struct Completer {
    values: Values,
    positional: bool,
}

impl ValueCompleter for Completer {
    fn complete(&self, typed: &OsStr) -> Vec<CompletionCandidate> {
        let mut out = self.candidates(typed);
        if self.positional {
            out.push(CompletionCandidate::new("").id(Some(POSITIONAL.into())));
        }
        out
    }
}

impl Completer {
    fn candidates(&self, typed: &OsStr) -> Vec<CompletionCandidate> {
        let (values, Some(text)) = (self.values, typed.to_str()) else {
            return Vec::new();
        };
        let paths = match values {
            Values::Free => return Vec::new(),
            Values::File => return PathCompleter::file().complete(typed),
            Values::Dir => return PathCompleter::dir().complete(typed),
            Values::ProjectPath | Values::WorktreePath => true,
            _ => false,
        };
        let owned = text.to_owned();
        let found = within(move |line| values::find(values, line, &owned)).unwrap_or_default();
        let mut out: Vec<CompletionCandidate> = (found.into_iter())
            .filter(|(value, _)| value.starts_with(text))
            .enumerate()
            .map(|(i, (value, help))| {
                let help = (!help.trim().is_empty()).then(|| help.into());
                CompletionCandidate::new(value)
                    .help(help)
                    .display_order(Some(i))
            })
            .collect();
        // Any directory will do for these; the known ones come first, and
        // alone until something is typed.
        if paths && (out.is_empty() || !text.is_empty()) {
            let known: Vec<OsString> = out.iter().map(|c| c.get_value().to_owned()).collect();
            let more = PathCompleter::dir()
                .complete(typed)
                .into_iter()
                .filter(|c| {
                    let path = Path::new(c.get_value());
                    !known.iter().any(|k| Path::new(k) == path)
                });
            out.extend(more.map(|c| c.display_order(Some(known.len()))));
        }
        out
    }
}

/// [`WAIT`], or [`WAIT_ENV`]'s.
fn wait() -> Duration {
    (std::env::var(WAIT_ENV).ok())
        .filter(|_| cfg!(debug_assertions))
        .and_then(|ms| ms.parse().ok())
        .map_or(WAIT, Duration::from_millis)
}

/// How long is left to look values up.
fn left() -> Duration {
    wait().saturating_sub(STARTED.elapsed())
}

/// What `look` finds in the time left, on a thread of its own so that
/// nothing it waits on holds up the prompt.
fn within<T: Send + 'static>(look: impl FnOnce(&'static Line) -> T + Send + 'static) -> Option<T> {
    let line = LINE.get()?;
    let (send, found) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(look(line));
    });
    found.recv_timeout(left()).ok()
}

/// A candidate as the shells' adapters print it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Offer {
    value: String,
    help: Option<String>,
}

/// What to offer for `word`, the shell's words before it being `before`,
/// the command's name first.
fn offers(cmd: &mut Command, before: Vec<String>, word: &str) -> Vec<Offer> {
    let _ = LINE.set(Line::parse(cmd, &before));
    let index = before.len();
    let words = (before.into_iter().chain([word.to_owned()]))
        .map(OsString::from)
        .collect();
    let here = std::env::current_dir().ok();
    let found =
        clap_complete::engine::complete(cmd, words, index, here.as_deref()).unwrap_or_default();
    let is =
        |c: &CompletionCandidate, kind: &str| c.get_id().is_some_and(|id| id.starts_with(kind));
    let positional = found.iter().any(|c| is(c, POSITIONAL));
    let valued = found.iter().any(|c| !is(c, "arg::"));
    found
        .into_iter()
        .filter(|c| !is(c, POSITIONAL))
        // clap offers a hidden command or flag once nothing else matches.
        .filter(|c| !(c.is_hide_set() && (is(c, "arg::") || is(c, "command::"))))
        // Flags wait for a `-` where a value is due.
        .filter(|c| !(word.is_empty() && (positional || valued) && is(c, "arg::")))
        .filter_map(|c| {
            let value = c.get_value().to_str()?.to_owned();
            // A line of the answer is one candidate, and the terminal
            // shows it as it is.
            (!value.chars().any(char::is_control)).then(|| Offer {
                value,
                help: c.get_help().and_then(|h| {
                    let of_clap = is(&c, "arg::") || is(&c, "command::");
                    short(&h.to_string(), of_clap)
                }),
            })
        })
        .collect()
}

/// `help` as a few words on one line: cut to [`HELP_MAX`], and `prose` to
/// its first sentence, at a clause if that is too long.
fn short(help: &str, prose: bool) -> Option<String> {
    let line: String = (help.lines().next()?.chars())
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut line = line.trim();
    if prose {
        line = line
            .split(". ")
            .next()
            .unwrap_or(line)
            .trim_end_matches('.');
    }
    let Some((cut, _)) = line.char_indices().nth(HELP_MAX) else {
        return (!line.is_empty()).then(|| line.to_owned());
    };
    let clause = [", ", ": ", "; ", " ("]
        .iter()
        .filter_map(|m| line[..cut].rfind(m))
        .max();
    match clause.filter(|end| prose && *end > HELP_MAX / 3) {
        Some(end) => Some(line[..end].to_owned()),
        None => Some(format!("{}…", line[..cut].trim_end())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every argument that takes a value is in the table, so that a new
    /// one gets its completion, or [`Values::Free`], when it is added.
    #[test]
    fn every_argument_s_values_are_decided() {
        fn walk(cmd: &Command, path: &mut Vec<String>, undecided: &mut Vec<String>) {
            for arg in cmd.get_arguments() {
                let names: Vec<&str> = path.iter().map(String::as_str).collect();
                if arg.get_action().takes_values()
                    && arg.get_possible_values().is_empty()
                    && table::values(&names, arg).is_none()
                {
                    undecided.push(format!("{} {}", path.join(" "), arg.get_id()));
                }
            }
            for sub in cmd.get_subcommands() {
                path.push(sub.get_name().to_owned());
                walk(sub, path, undecided);
                path.pop();
            }
        }
        let mut undecided = Vec::new();
        let cmd = <crate::Cli as clap::CommandFactory>::command();
        walk(&cmd, &mut Vec::new(), &mut undecided);
        assert!(
            undecided.is_empty(),
            "add these to complete/table.rs:\n{}",
            undecided.join("\n")
        );
    }

    #[test]
    fn a_description_is_one_short_line() {
        let prose = |help: &str| short(help, true);
        assert_eq!(
            prose("Wait for it. Then go.").as_deref(),
            Some("Wait for it")
        );
        assert_eq!(
            short("v1. Fix\x1b[31m\tit\nmore", false).as_deref(),
            Some("v1. Fix [31m it")
        );
        assert_eq!(prose(" \n"), None);
        let long = format!("Open a directory as a project, {}", "word ".repeat(40));
        assert_eq!(
            prose(&long).as_deref(),
            Some("Open a directory as a project")
        );
        let cut = short(&long, false).unwrap();
        assert!(cut.ends_with('…') && cut.chars().count() <= HELP_MAX + 1);
    }
}
