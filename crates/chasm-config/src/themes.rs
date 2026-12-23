//! The user's colour themes: the YAML files in `themes/`, beside the
//! config file, each a theme `ui.theme` can name by its file's name.
//!
//! A file gives eight colours and may give a few more
//! ([`CustomColors`]); the app derives the others and adjusts what would
//! be hard to read. Whether a theme is dark follows from its background
//! and foreground.
//!
//! A file with an error gives no theme, unless an earlier reading did:
//! then that one stays, so a typo made while editing the theme in use
//! doesn't switch themes.

use std::fs;
use std::path::{Path, PathBuf};

use chasm_model::config::{CustomColors, CustomTheme, Rgb, SYNTAX_ROLES};

use crate::yaml::{self, Kind, Node};
use crate::{Diagnostic, Severity, ThemeId, ThemeSetting, ghostty};

/// The directory's name beside the config file.
pub const DIR: &str = "themes";

/// The least contrast between a theme's text and what it is on for them to
/// be taken as meant: below what is readable, as the app raises it.
const MIN_CONTRAST: f64 = 1.5;

/// The most theme files read, the longest name one gives and the most
/// problems told of one: every app is sent them all.
const MAX_FILES: usize = 200;
const MAX_NAME: usize = 60;
const MAX_PROBLEMS: usize = 20;

/// The longest a key or a message about a file is told, in characters.
const MAX_TOLD: usize = 300;

/// The theme files as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Themes {
    /// By file name.
    pub themes: Vec<ThemeId>,
    pub diagnostics: Vec<Diagnostic>,
    /// The directory and the files in it, whose change changes this.
    pub watch: Vec<PathBuf>,
}

/// Reads the theme files beside the config file at `config`. A file that
/// doesn't read keeps the theme of its name in `last`, an earlier
/// reading's.
pub fn read(config: &Path, last: &[ThemeId]) -> Themes {
    let dir = config.with_file_name(DIR);
    let mut files: Vec<PathBuf> = (fs::read_dir(&dir).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| {
            let hidden = (path.file_name()).is_none_or(|n| n.to_string_lossy().starts_with('.'));
            let yaml = (path.extension()).is_some_and(|e| e == "yaml" || e == "yml");
            !hidden && yaml
        })
        .collect();
    files.sort();
    let mut out = Themes {
        watch: vec![dir],
        ..Themes::default()
    };
    for (n, path) in files.into_iter().enumerate() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let file = format!("{DIR}/{name}");
        let slug = path.file_stem().unwrap_or_default().to_string_lossy();
        let mut reader = Reader::default();
        if n == MAX_FILES {
            let why = format!("not read, nor those after it: only {MAX_FILES} theme files are");
            reader.error(None, None, why);
            out.diagnostics.extend(reader.told(&file));
            break;
        }
        let theme = match check_slug(&slug, &out.themes) {
            Ok(()) => reader.theme(&path, &slug).or_else(|| {
                let kept = last.iter().find(|t| t.as_str() == slug);
                kept.copied()
            }),
            Err(why) => {
                reader.error(None, None, why);
                None
            }
        };
        out.themes.extend(theme);
        out.diagnostics.extend(reader.told(&file));
        out.watch.push(path);
    }
    out
}

/// Whether a file called `slug` can be a theme beside `others`.
fn check_slug(slug: &str, others: &[ThemeId]) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let starts = slug.starts_with(|c: char| c.is_ascii_alphanumeric());
    // YAML reads a plain `null` as no value.
    if !starts || !slug.chars().all(plain) || slug.eq_ignore_ascii_case("null") {
        return Err(
            "the file's name is the theme's: use only letters, digits, - and _, such as my-theme.yaml"
                .to_owned(),
        );
    }
    let same = |other: &str| other.eq_ignore_ascii_case(slug);
    if ThemeSetting::ALL.iter().any(|t| same(t.as_str())) {
        return Err(format!("{slug} is a built-in name: rename the file"));
    }
    if others.iter().any(|t| same(t.as_str())) {
        return Err(format!("another file is called {slug}: rename one"));
    }
    Ok(())
}

/// Reads one file, noting its problems.
#[derive(Default)]
struct Reader {
    diagnostics: Vec<Diagnostic>,
}

impl Reader {
    /// The problems to tell of `file`, errors before warnings where there
    /// are too many.
    fn told(mut self, file: &str) -> impl Iterator<Item = Diagnostic> + use<> {
        let more = self.diagnostics.len().saturating_sub(MAX_PROBLEMS);
        if more > 0 {
            self.diagnostics
                .sort_by_key(|d| d.severity != Severity::Error);
            self.diagnostics.truncate(MAX_PROBLEMS);
            let last = &mut self.diagnostics[MAX_PROBLEMS - 1];
            last.message = format!("{} (and {more} more problems)", cut(&last.message));
        }
        let file = file.to_owned();
        self.diagnostics.into_iter().map(move |d| Diagnostic {
            file: Some(file.clone()),
            key: d.key.as_deref().map(cut),
            message: cut(&d.message),
            ..d
        })
    }

    fn error(&mut self, line: Option<u32>, key: Option<&str>, message: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::error(line, key.map(str::to_owned), message));
    }

    /// The theme in the file at `path`, if it has no error.
    fn theme(&mut self, path: &Path, slug: &str) -> Option<ThemeId> {
        let Some(text) = ghostty::read_file(path) else {
            self.error(
                None,
                None,
                "cannot read: expected a text file up to 256 KiB",
            );
            return None;
        };
        let root = match yaml::parse(&text) {
            Ok((root, _)) => root,
            Err(e) => {
                self.error(e.line, None, e.message);
                return None;
            }
        };
        let mut raw = Raw::new();
        if let Some(root) = root.as_ref().filter(|root| !root.is_null()) {
            self.mapping(root, "", &mut raw);
        }
        self.finish(raw, slug)
    }

    /// Reads the keys of `node`, a mapping at `prefix`.
    fn mapping(&mut self, node: &Node, prefix: &str, raw: &mut Raw) {
        let Kind::Map(entries) = &node.kind else {
            let message = format!("expected a mapping of colours, not {}", node.kind_name());
            let key = prefix.strip_suffix('.');
            return self.error(Some(node.line), key, message);
        };
        for entry in entries {
            let key = format!("{prefix}{}", entry.key);
            match key.as_str() {
                "name" => match crate::scalar(&entry.value, "a name") {
                    Ok(name) if name.trim().chars().count() > MAX_NAME => {
                        let why = format!("expected a name of up to {MAX_NAME} characters");
                        self.error(Some(entry.line), Some(&key), why);
                    }
                    Ok(name) if !name.trim().is_empty() && !name.contains(char::is_control) => {
                        raw.name = Some(name.trim().to_owned());
                    }
                    Ok(_) => self.error(Some(entry.line), Some(&key), "expected a name"),
                    Err(why) => self.error(Some(entry.line), Some(&key), why),
                },
                "syntax" | "terminal" if entry.value.is_null() => {}
                "syntax" | "terminal" => self.mapping(&entry.value, &format!("{key}."), raw),
                _ => {
                    let Some(slot) = raw.slot(&key) else {
                        let warning = Diagnostic::warning(entry.line, &key, "unknown key");
                        self.diagnostics.push(warning);
                        continue;
                    };
                    match color(&entry.value) {
                        Ok(color) => *slot = Slot::Set(color, entry.line),
                        Err(why) => {
                            *slot = Slot::Wrong;
                            self.error(Some(entry.line), Some(&key), why);
                        }
                    }
                }
            }
        }
    }

    /// The theme `raw` makes, if nothing is missing or wrong with it.
    fn finish(&mut self, mut raw: Raw, slug: &str) -> Option<ThemeId> {
        let missing: Vec<&str> = (REQUIRED.iter().copied())
            .filter(|key| matches!(raw.slot(key), Some(Slot::Unset)))
            .collect();
        if !missing.is_empty() {
            let message = format!("missing colours: {}", missing.join(", "));
            self.error(None, None, message);
        }
        if self.failed() {
            return None;
        }
        let mut given = |key: &str| match raw.slot(key) {
            Some(Slot::Set(color, line)) => Some((*color, *line)),
            _ => None,
        };
        let background = given("background")?;
        let foreground = given("foreground")?;
        let dark = luminance(background.0) < luminance(foreground.0);
        // What text is drawn on must suit the text.
        let term_text = given("terminal.foreground").unwrap_or(foreground);
        for (key, on, text) in [
            ("background", Some(background), foreground),
            ("panel", given("panel"), foreground),
            ("raised", given("raised"), foreground),
            ("hover", given("hover"), foreground),
            ("selected", given("selected"), foreground),
            (
                "terminal.background",
                given("terminal.background"),
                term_text,
            ),
        ] {
            let Some((on, line)) = on else { continue };
            // The background decides which way round the theme is.
            if (luminance(on) < luminance(text.0)) != dark && contrast(on, text.0) >= MIN_CONTRAST {
                let (kind, than) = if dark {
                    ("dark", "darker")
                } else {
                    ("light", "lighter")
                };
                let message = format!("must be {than} than the text on it, as the theme is {kind}");
                self.error(Some(line), Some(key), message);
            } else if contrast(on, text.0) < MIN_CONTRAST {
                let than = if dark { "darker" } else { "lighter" };
                let text = if key == "terminal.background" && text != foreground {
                    "terminal.foreground"
                } else {
                    "foreground"
                };
                let message = format!("too close to {text} to read: make it {than}");
                self.error(Some(line), Some(key), message);
            }
        }
        if self.failed() {
            return None;
        }
        let mut color = |key: &str| given(key).map(|(color, _)| color);
        let mut colors = CustomColors {
            background: background.0,
            foreground: foreground.0,
            accent: color("accent")?,
            red: color("red")?,
            green: color("green")?,
            yellow: color("yellow")?,
            purple: color("purple")?,
            cyan: color("cyan")?,
            orange: color("orange"),
            panel: color("panel"),
            raised: color("raised"),
            hover: color("hover"),
            selected: color("selected"),
            border: color("border"),
            muted: color("muted"),
            question: color("question"),
            ..CustomColors::default()
        };
        for role in SYNTAX_ROLES {
            let given = color(&format!("syntax.{role}"));
            colors.syntax.extend(given.map(|c| (role.to_owned(), c)));
        }
        let terminal = &mut colors.terminal;
        terminal.background = color("terminal.background");
        terminal.foreground = color("terminal.foreground");
        terminal.cursor = color("terminal.cursor");
        terminal.selection = color("terminal.selection");
        for (slot, name) in terminal.ansi.iter_mut().zip(ANSI) {
            *slot = color(&format!("terminal.{name}"));
        }
        let theme = CustomTheme {
            slug: slug.to_owned(),
            name: raw.name.unwrap_or_else(|| slug.to_owned()),
            dark,
            colors,
        };
        Some(ThemeId::Custom(theme.intern()))
    }

    fn failed(&self) -> bool {
        (self.diagnostics.iter()).any(|d| d.severity == Severity::Error)
    }
}

/// `text`, cut to [`MAX_TOLD`] characters.
fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_TOLD) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// The colours a theme can't do without.
const REQUIRED: [&str; 8] = [
    "background",
    "foreground",
    "accent",
    "red",
    "green",
    "yellow",
    "purple",
    "cyan",
];

const OPTIONAL: [&str; 12] = [
    "orange",
    "panel",
    "raised",
    "hover",
    "selected",
    "border",
    "muted",
    "question",
    "terminal.background",
    "terminal.foreground",
    "terminal.cursor",
    "terminal.selection",
];

/// The ANSI colours' keys within `terminal`, in order.
const ANSI: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

/// How many colours a file can give.
const SLOTS: usize = REQUIRED.len() + OPTIONAL.len() + ANSI.len() + SYNTAX_ROLES.len();

/// A colour's key as the file has it.
#[derive(Clone, Copy, Default)]
enum Slot {
    #[default]
    Unset,
    /// Given, with a value that isn't a colour.
    Wrong,
    /// The colour and its line.
    Set(Rgb, u32),
}

/// What a file says, by key.
struct Raw {
    name: Option<String>,
    slots: [Slot; SLOTS],
}

impl Raw {
    fn new() -> Self {
        Self {
            name: None,
            slots: [Slot::Unset; SLOTS],
        }
    }

    /// The colour at `key`, a dotted path; `None` for a key there isn't.
    fn slot(&mut self, key: &str) -> Option<&mut Slot> {
        let flat = REQUIRED.len() + OPTIONAL.len();
        let within = |section: &str, keys: &[&str]| {
            let key = key.strip_prefix(section)?;
            keys.iter().position(|k| *k == key)
        };
        let at = (REQUIRED.iter().chain(&OPTIONAL))
            .position(|k| *k == key)
            .or_else(|| Some(flat + within("terminal.", &ANSI)?))
            .or_else(|| Some(flat + ANSI.len() + within("syntax.", &SYNTAX_ROLES)?))?;
        Some(&mut self.slots[at])
    }
}

fn color(node: &Node) -> Result<Rgb, String> {
    const EXPECTED: &str = "a colour like \"#1e2326\"";
    if node.is_null() {
        return Err(format!(
            "expected {EXPECTED}; without the quotes, YAML reads # as a comment"
        ));
    }
    let text = crate::scalar(node, EXPECTED)?;
    ghostty::hex(&text).ok_or_else(|| format!("expected {EXPECTED}, not {text:?}"))
}

/// WCAG relative luminance.
fn luminance(color: Rgb) -> f64 {
    let [r, g, b] = color.map(|c| {
        let c = f64::from(c) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio.
fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERFOREST: &str = "name: Everforest\nbackground: \"#1e2326\"\nforeground: d3c6aa\n\
        accent: \"7fbbb3\"\nred: \"#e67e80\"\ngreen: \"#a7c080\"\nyellow: \"#dbbc7f\"\n\
        purple: \"#d699b6\"\ncyan: \"#83c092\"\n";

    struct Home(tempfile::TempDir);

    impl Home {
        fn new(files: &[(&str, &str)]) -> Self {
            let home = Self(tempfile::tempdir().unwrap());
            fs::create_dir(home.0.path().join(DIR)).unwrap();
            for (name, text) in files {
                home.write(name, text);
            }
            home
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.path().join(DIR).join(name), text).unwrap();
        }

        fn config(&self) -> PathBuf {
            self.0.path().join("config.yaml")
        }

        fn read(&self) -> Themes {
            read(&self.config(), &[])
        }
    }

    fn messages(themes: &Themes) -> Vec<String> {
        (themes.diagnostics.iter())
            .map(|d| d.render("config.yaml"))
            .collect()
    }

    fn custom(id: ThemeId) -> &'static CustomTheme {
        match id {
            ThemeId::Custom(theme) => theme,
            _ => panic!("{id} is built in"),
        }
    }

    #[test]
    fn a_file_gives_a_theme_named_after_it() {
        let more = "orange: \"#e69875\"\nselected: \"#374145\"\nsyntax:\n  type: \"#7fbbb3\"\nterminal:\n  cursor: \"#fff\"\n  bright_white: \"#fffbef\"\n";
        let light = EVERFOREST
            .replace("#1e2326", "#efebd4")
            .replace("d3c6aa", "5c6a72")
            .replace("name: Everforest\n", "");
        let home = Home::new(&[
            ("everforest.yaml", &format!("{EVERFOREST}{more}")),
            ("day.yml", &light),
            (".everforest.yaml.swp", "["),
            (".hidden.yaml", "["),
            ("notes.txt", "["),
        ]);
        let themes = home.read();
        assert_eq!(messages(&themes), [""; 0]);
        let [day, everforest] = themes.themes[..] else {
            panic!("{themes:?}");
        };
        assert_eq!(
            (day.as_str(), day.label(), day.is_dark()),
            ("day", "day", false)
        );
        assert_eq!(everforest.label(), "Everforest");
        assert!(everforest.is_dark());
        let colors = &custom(everforest).colors;
        assert_eq!(colors.background, [0x1e, 0x23, 0x26]);
        assert_eq!(colors.foreground, [0xd3, 0xc6, 0xaa]);
        assert_eq!(colors.orange, Some([0xe6, 0x98, 0x75]));
        assert_eq!(colors.selected, Some([0x37, 0x41, 0x45]));
        assert_eq!(colors.panel, None);
        assert_eq!(
            colors.syntax,
            [("type".to_owned(), [0x7f, 0xbb, 0xb3])].into()
        );
        assert_eq!(colors.terminal.cursor, Some([0xff; 3]));
        assert_eq!(colors.terminal.ansi[15], Some([0xff, 0xfb, 0xef]));
        assert_eq!(colors.terminal.ansi[1], None);
        // The directory and both files are watched.
        assert_eq!(themes.watch.len(), 3);
    }

    #[test]
    fn no_directory_is_no_themes_and_is_watched_for() {
        let dir = tempfile::tempdir().unwrap();
        let themes = read(&dir.path().join("config.yaml"), &[]);
        assert_eq!(themes.themes, []);
        assert_eq!(themes.diagnostics, []);
        assert_eq!(themes.watch, [dir.path().join(DIR)]);
    }

    #[test]
    fn problems_name_their_file_and_line() {
        let unquoted = EVERFOREST.replace("\"#1e2326\"", "#1e2326");
        let wrong = EVERFOREST
            .replace("\"7fbbb3\"", "teal")
            .replace("cyan: \"#83c092\"\n", "borders: \"#83c092\"\n");
        let home = Home::new(&[
            ("a.yaml", &unquoted),
            ("b.yaml", &wrong),
            ("c.yaml", "- red\n"),
            ("d.yaml", "red: [\n"),
        ]);
        let themes = home.read();
        assert_eq!(themes.themes, []);
        let messages = messages(&themes);
        assert_eq!(
            messages[..4],
            [
                "themes/a.yaml:2: background: expected a colour like \"#1e2326\"; without the quotes, YAML reads # as a comment",
                "themes/b.yaml:4: accent: expected a colour like \"#1e2326\", not \"teal\"",
                "themes/b.yaml:9: warning: borders: unknown key",
                "themes/b.yaml: missing colours: cyan",
            ]
        );
        assert_eq!(
            messages[4],
            "themes/c.yaml:1: expected a mapping of colours, not a list"
        );
        assert!(messages.last().unwrap().starts_with("themes/d.yaml:"));
    }

    #[test]
    fn an_empty_file_lists_every_colour_it_needs() {
        let home = Home::new(&[("mine.yaml", "")]);
        assert_eq!(
            messages(&home.read()),
            [format!(
                "themes/mine.yaml: missing colours: {}",
                REQUIRED.join(", ")
            )]
        );
    }

    #[test]
    fn a_name_that_is_taken_or_cannot_be_written_is_refused() {
        for name in [
            "nord.yaml",
            "Default.yaml",
            "system.yaml",
            "null.yaml",
            "my theme.yaml",
            "-x.yaml",
        ] {
            let themes = Home::new(&[(name, EVERFOREST)]).read();
            assert_eq!(themes.themes, [], "{name}");
            assert_eq!(themes.diagnostics.len(), 1, "{name}");
        }
        let themes = Home::new(&[("a.yaml", EVERFOREST), ("a.yml", EVERFOREST)]).read();
        assert_eq!(themes.themes.len(), 1);
        assert_eq!(
            messages(&themes),
            ["themes/a.yml: another file is called a: rename one"]
        );
    }

    #[test]
    fn surfaces_text_cannot_be_read_on_are_refused() {
        let refused = |text: &str, expected: &str| {
            let themes = Home::new(&[("mine.yaml", text)]).read();
            assert_eq!(themes.themes, [], "{text}");
            assert_eq!(messages(&themes), [expected]);
        };
        refused(
            &EVERFOREST.replace("d3c6aa", "2a3034"),
            "themes/mine.yaml:2: background: too close to foreground to read: make it darker",
        );
        refused(
            &format!("{EVERFOREST}panel: \"#efebd4\"\n"),
            "themes/mine.yaml:10: panel: too close to foreground to read: make it darker",
        );
        refused(
            &format!("{EVERFOREST}panel: \"#ffffff\"\n"),
            "themes/mine.yaml:10: panel: must be darker than the text on it, as the theme is dark",
        );
        refused(
            &format!(
                "{EVERFOREST}terminal:\n  background: \"#222222\"\n  foreground: \"#333333\"\n"
            ),
            "themes/mine.yaml:11: terminal.background: too close to terminal.foreground to read: make it darker",
        );
    }

    #[test]
    fn what_is_told_of_the_files_is_bounded() {
        // Every app is sent it in one message.
        let long = "x".repeat(200_000);
        let named = EVERFOREST.replace("Everforest", &long);
        let themes = Home::new(&[("mine.yaml", &named)]).read();
        assert_eq!(themes.themes, []);
        assert_eq!(
            messages(&themes),
            ["themes/mine.yaml:1: name: expected a name of up to 60 characters"]
        );

        let long = &long[..50_000];
        let unknown: String = (0..500).map(|n| format!("k{n}: 1\n")).collect();
        let text = format!("{EVERFOREST}{}: 1\n{unknown}", &long[..1000]).replace("7fbbb3", long);
        let themes = Home::new(&[("mine.yaml", &text)]).read();
        assert_eq!(themes.diagnostics.len(), MAX_PROBLEMS);
        assert_eq!(themes.diagnostics[0].severity, Severity::Error);
        let told: usize = messages(&themes).iter().map(String::len).sum();
        assert!(told < 10_000, "{told}");
        let last = &themes.diagnostics[MAX_PROBLEMS - 1].message;
        assert!(last.ends_with("(and 482 more problems)"), "{last}");

        let files: Vec<String> = (0..MAX_FILES + 5)
            .map(|n| format!("t{n:03}.yaml"))
            .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|f| (f.as_str(), EVERFOREST)).collect();
        let themes = Home::new(&files).read();
        assert_eq!(themes.themes.len(), MAX_FILES);
        assert_eq!(
            messages(&themes),
            ["themes/t200.yaml: not read, nor those after it: only 200 theme files are"]
        );
    }

    #[test]
    fn what_is_no_theme_is_refused() {
        let refused = |text: &str, expected: &str| {
            let themes = Home::new(&[("mine.yaml", text)]).read();
            assert_eq!(themes.themes, [], "{expected}");
            assert_eq!(messages(&themes), [expected]);
        };
        refused(
            &EVERFOREST.replace("Everforest", "\" \""),
            "themes/mine.yaml:1: name: expected a name",
        );
        refused(
            &EVERFOREST.replace("Everforest", "\"a\\tb\""),
            "themes/mine.yaml:1: name: expected a name",
        );
        refused(
            &format!("{EVERFOREST}syntax: \"#ffffff\"\n"),
            "themes/mine.yaml:10: syntax: expected a mapping of colours, not a scalar",
        );
        refused(
            &format!("{EVERFOREST}#{}", " ".repeat(256 << 10)),
            "themes/mine.yaml: cannot read: expected a text file up to 256 KiB",
        );
        let home = Home::new(&[]);
        fs::create_dir(home.0.path().join(DIR).join("mine.yaml")).unwrap();
        assert_eq!(
            messages(&home.read()),
            ["themes/mine.yaml: cannot read: expected a text file up to 256 KiB"]
        );
    }

    #[test]
    fn a_broken_edit_keeps_the_last_good_theme() {
        let home = Home::new(&[("mine.yaml", EVERFOREST)]);
        let good = home.read();
        home.write("mine.yaml", &EVERFOREST.replace("d3c6aa", "d3c6a"));
        let broken = read(&home.config(), &good.themes);
        assert_eq!(broken.themes, good.themes);
        assert_eq!(broken.diagnostics.len(), 1);
        assert_eq!(home.read().themes, []);
    }
}
