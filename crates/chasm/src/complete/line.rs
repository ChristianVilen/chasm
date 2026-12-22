//! The words before the one completed, read as clap would, so that one
//! argument's candidates can depend on another's value.

use clap::{Arg, Command};

/// The subcommands and values given so far.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Line {
    /// The subcommands, without `chasm`.
    pub path: Vec<String>,
    values: Vec<(String, String)>,
}

impl Line {
    /// Reads `words`, the command's name first. What doesn't parse is
    /// skipped: the line is still being written.
    pub fn parse(root: &Command, words: &[String]) -> Self {
        let mut line = Self::default();
        let mut cmd = root;
        let mut positional = 1;
        let mut only_positionals = false;
        let mut words = words.iter().skip(1);
        while let Some(word) = words.next() {
            if !only_positionals {
                if let Some(sub) = cmd.find_subcommand(word) {
                    line.path.push(sub.get_name().to_owned());
                    (cmd, positional) = (sub, 1);
                    continue;
                }
                if word == "--" {
                    only_positionals = true;
                    continue;
                }
                if let Some(flag) = word.strip_prefix("--") {
                    let (flag, value) = match flag.split_once('=') {
                        Some((flag, value)) => (flag, Some(value)),
                        None => (flag, None),
                    };
                    let arg = cmd.get_arguments().find(|a| a.get_long() == Some(flag));
                    line.option(arg, value, &mut words);
                    continue;
                }
                if let Some(flags) = word.strip_prefix('-').filter(|f| !f.is_empty()) {
                    // The first short flag taking a value takes the rest.
                    let found = flags.char_indices().find_map(|(i, c)| {
                        let arg = (cmd.get_arguments()).find(|a| a.get_short() == Some(c))?;
                        (arg.get_action().takes_values())
                            .then_some((arg, &flags[i + c.len_utf8()..]))
                    });
                    if let Some((arg, rest)) = found {
                        let rest = (!rest.is_empty()).then(|| rest.trim_start_matches('='));
                        line.option(Some(arg), rest, &mut words);
                    }
                    continue;
                }
            }
            let arg = (cmd.get_positionals()).find(|a| a.get_index() == Some(positional));
            if let Some(arg) = arg {
                line.set(arg, word);
                let many = arg.get_num_args().is_some_and(|n| n.max_values() > 1);
                positional += usize::from(!many);
            }
        }
        line
    }

    fn option<'a>(
        &mut self,
        arg: Option<&Arg>,
        value: Option<&str>,
        words: &mut impl Iterator<Item = &'a String>,
    ) {
        let Some(arg) = arg.filter(|a| a.get_action().takes_values()) else {
            return;
        };
        if let Some(value) = value.or_else(|| words.next().map(String::as_str)) {
            self.set(arg, value);
        }
    }

    fn set(&mut self, arg: &Arg, value: &str) {
        self.values
            .push((arg.get_id().to_string(), value.to_owned()));
    }

    /// The last value given for argument `id`.
    pub fn value(&self, id: &str) -> Option<&str> {
        (self.values.iter().rev())
            .find(|(name, _)| name == id)
            .map(|(_, value)| value.as_str())
    }

    /// Every value given for argument `id`.
    pub fn all<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a str> {
        (self.values.iter())
            .filter(move |(name, _)| name == id)
            .map(|(_, value)| value.as_str())
    }

    /// Whether the line runs the command `path`, or one below it.
    pub fn runs(&self, path: &[&str]) -> bool {
        self.path.len() >= path.len() && self.path.iter().zip(path).all(|(a, b)| a == b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(words: &str) -> Line {
        let mut cmd = <crate::Cli as clap::CommandFactory>::command();
        cmd.build();
        let words: Vec<String> = words.split(' ').map(str::to_owned).collect();
        Line::parse(&cmd, &words)
    }

    #[test]
    fn values_are_read_in_every_form() {
        let read = line("chasm agent new --harness codex --model=gpt -a fast --detach hello");
        assert_eq!(read.path, ["agent", "new"]);
        assert_eq!(read.value("harness"), Some("codex"));
        assert_eq!(read.value("model"), Some("gpt"));
        assert_eq!(read.value("preset"), Some("fast"));
        assert_eq!(read.value("prompt"), Some("hello"));
        assert!(read.runs(&["agent"]) && !read.runs(&["agent", "new", "x"]));
        let waits = line("chasm agent wait one --all two");
        assert_eq!(waits.all("agents").collect::<Vec<_>>(), ["one", "two"]);
        // An unfinished option has no value yet.
        assert_eq!(line("chasm agent new --harness").value("harness"), None);
        assert_eq!(line("chasm docs -- --x").value("page"), Some("--x"));
    }
}
