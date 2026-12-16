//! `editor`: the command that opens a worktree, or a file at a line, and
//! where it runs.

use std::ffi::{OsStr, OsString};

use serde::{Deserialize, Serialize};

use super::popups::SizeSpec;

/// `editor`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Editor {
    /// `command`, or `editor` written as a command: the directory or file
    /// is appended, with a line in the form the editor takes. `None` picks
    /// the editor from `$VISUAL`, `$EDITOR` or those installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `file`: the command opening a file at a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Template>,
    /// `in`. Default [`Place::Auto`].
    #[serde(default, skip_serializing_if = "Place::is_auto")]
    pub place: Place,
    /// `keep`: a terminal's pane stays once the editor exits, showing how
    /// it ended, with ↵ to open a shell there. Default false: it closes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
    /// `size`: a popup's size. Default the preset `big`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SizeSpec>,
}

/// Where the editor runs: `in`. It is sent by its name in the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Place {
    /// An editor known to edit in its terminal (vim, nvim, hx, emacs…) in
    /// a new tab, any other as an app.
    #[default]
    Auto,
    /// In a terminal split to the right of the selected pane.
    SplitRight,
    /// In a terminal split below the selected pane.
    SplitDown,
    /// In a new terminal tab.
    Tab,
    /// In a popup over the window.
    Popup,
    /// As a process of its own, with a window of its own.
    App,
}

impl Place {
    pub const NAMES: [(&str, Place); 6] = [
        ("auto", Place::Auto),
        ("split-right", Place::SplitRight),
        ("split-down", Place::SplitDown),
        ("tab", Place::Tab),
        ("popup", Place::Popup),
        ("app", Place::App),
    ];

    fn is_auto(&self) -> bool {
        *self == Place::Auto
    }

    /// The place `name` names, as `in` is written.
    pub fn named(name: &str) -> Result<Self, String> {
        let place = Self::NAMES.iter().find(|(n, _)| *n == name);
        place.map(|(_, p)| *p).ok_or_else(|| {
            let names: Vec<_> = Self::NAMES.iter().map(|(n, _)| *n).collect();
            format!("expected one of {}, not {name:?}", names.join(", "))
        })
    }

    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(_, p)| *p == self)
            .map_or("auto", |(n, _)| n)
    }
}

impl From<Place> for String {
    fn from(place: Place) -> Self {
        place.name().to_owned()
    }
}

impl TryFrom<String> for Place {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        Self::named(&name)
    }
}

/// A command with placeholders, as words. It is sent as written, and read
/// again on arrival.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Template {
    /// As written.
    pub text: String,
    pub words: Vec<String>,
}

impl From<Template> for String {
    fn from(template: Template) -> Self {
        template.text
    }
}

impl TryFrom<String> for Template {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        Self::parse(&text)
    }
}

/// What a [`Template`]'s placeholders stand for.
#[derive(Clone, Copy, Debug)]
pub struct Fill<'a> {
    pub path: &'a OsStr,
    pub line: u32,
    pub column: u32,
    pub root: &'a OsStr,
}

const PLACEHOLDERS: [&str; 4] = ["path", "line", "column", "root"];

/// A word's pieces: text, or a placeholder by name.
fn pieces(word: &str) -> Result<Vec<Result<String, &'static str>>, String> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                text.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                text.push('}');
            }
            '{' => {
                let mut name = String::new();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '}' {
                        closed = true;
                        break;
                    }
                    name.push(c);
                }
                if !closed {
                    return Err(format!("{{{name} isn't closed: write {{{{ for a brace"));
                }
                let Some(known) = PLACEHOLDERS.iter().find(|p| **p == name) else {
                    return Err(format!(
                        "unknown placeholder {{{name}}}: use {{path}}, {{line}}, {{column}} or {{root}}, and {{{{ for a brace"
                    ));
                };
                out.push(Ok(std::mem::take(&mut text)));
                out.push(Err(*known));
            }
            '}' => return Err("a lone }: write }} for a brace".to_owned()),
            c => text.push(c),
        }
    }
    out.push(Ok(text));
    Ok(out)
}

impl Template {
    /// Reads `text`: words as a shell splits them, a program first that
    /// holds no placeholder, and `{path}` among the rest.
    pub fn parse(text: &str) -> Result<Self, String> {
        let words = shlex::split(text).ok_or("the command's quotes aren't closed")?;
        let Some((program, args)) = words.split_first().filter(|(p, _)| !p.is_empty()) else {
            return Err("expected a command, not an empty string".to_owned());
        };
        let mut path = false;
        for (i, word) in words.iter().enumerate() {
            let pieces = pieces(word)?;
            let holes = pieces.iter().filter_map(|p| p.as_ref().err().copied());
            if i == 0 && holes.clone().next().is_some() {
                return Err(format!("the program {program:?} can't be a placeholder"));
            }
            path |= holes.into_iter().any(|h| h == "path");
        }
        if !path || args.is_empty() {
            return Err("the command needs {path} for the file".to_owned());
        }
        Ok(Self {
            text: text.to_owned(),
            words,
        })
    }

    /// The command's words with the placeholders filled in, each still
    /// one word.
    pub fn expand(&self, fill: Fill) -> Vec<OsString> {
        (self.words.iter())
            .map(|word| {
                let mut out = OsString::new();
                for piece in pieces(word).expect("checked as read") {
                    match piece {
                        Ok(text) => out.push(text),
                        Err("path") => out.push(fill.path),
                        Err("root") => out.push(fill.root),
                        Err("line") => out.push(fill.line.max(1).to_string()),
                        Err(_) => out.push(fill.column.max(1).to_string()),
                    }
                }
                out
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill<'a>(path: &'a str, line: u32) -> Fill<'a> {
        Fill {
            path: OsStr::new(path),
            line,
            column: 0,
            root: OsStr::new("/w"),
        }
    }

    fn expand(template: &str, path: &str, line: u32) -> Vec<String> {
        (Template::parse(template).unwrap().expand(fill(path, line)))
            .into_iter()
            .map(|w| w.into_string().unwrap())
            .collect()
    }

    #[test]
    fn placeholders_fill_in_inside_their_word() {
        assert_eq!(
            expand("nvim +{line} {path}", "/w/a.rs", 11),
            ["nvim", "+11", "/w/a.rs"]
        );
        assert_eq!(
            expand("code -g '{path}:{line}:{column}'", "/w/a b.rs", 3),
            ["code", "-g", "/w/a b.rs:3:1"]
        );
        assert_eq!(
            expand("ed --root={root} {path} '{{x}}'", "/w/a", 0),
            ["ed", "--root=/w", "/w/a", "{x}"]
        );
        // An unknown line is the first.
        assert_eq!(expand("hx {path}:{line}", "/w/a", 0), ["hx", "/w/a:1"]);
    }

    #[test]
    fn hostile_names_stay_one_word_as_given() {
        for name in [
            "/t/a b.txt",
            "/t/it's \"q\".txt",
            "/t/x; rm -rf ~",
            "/t/$(touch pwned)`id`",
            "/t/-rf",
            "/t/{line}",
            "/t/a\nb",
        ] {
            assert_eq!(
                expand("nvim +{line} -- {path}", name, 2),
                ["nvim", "+2", "--", name]
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_path_keeps_its_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let path = OsStr::from_bytes(b"/t/\xff.txt");
        let words = Template::parse("e {path}:{line}").unwrap().expand(Fill {
            path,
            ..fill("", 4)
        });
        assert_eq!(words[1].as_bytes(), b"/t/\xff.txt:4");
    }

    #[test]
    fn bad_templates_are_refused() {
        for (text, error) in [
            ("nvim +{line}", "needs {path}"),
            ("{path}", "can't be a placeholder"),
            ("nvim {file}", "unknown placeholder {file}"),
            ("nvim {path", "isn't closed"),
            ("nvim } {path}", "a lone }"),
            ("nvim '{path}", "quotes"),
            ("   ", "empty"),
            ("'' {path}", "empty"),
        ] {
            let got = Template::parse(text).unwrap_err();
            assert!(got.contains(error), "{text}: {got}");
        }
    }
}
