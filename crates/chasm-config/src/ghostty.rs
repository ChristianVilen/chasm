//! The user's Ghostty config, read as Ghostty reads it, for
//! `terminal.theme: ghostty` and for the terminal font family chasm
//! inherits when its own file names none.
//!
//! - **Files**: `ghostty/config` then `ghostty/config.ghostty` under the
//!   XDG config directory, then, on macOS, the same two names under
//!   `~/Library/Application Support/com.mitchellh.ghostty`. A later file's
//!   value wins.
//! - **Includes**: `config-file` paths, relative to the file that names
//!   them, `~/` expanded, `?` marking one that may be missing. They load
//!   after every default file, in the order named, each file once.
//! - **Repeatable keys**: `palette` sets one entry at a time; `font-family`
//!   appends, and an empty value clears the list so far.
//! - **Theme**: `theme = name` is looked for in the user's
//!   `ghostty/themes` directory, then in Ghostty's resources; an absolute
//!   path, or one starting with `~/`, names the file itself. `light:X,dark:Y`
//!   names one for each OS appearance. Only the theme's colours apply, and
//!   the config's own colour keys override them.
//! - **Colours**: hex only (`#rgb`, `#rrggbb` or `rrggbb`); X11 colour
//!   names and `cell-foreground`/`cell-background` are skipped, leaving
//!   the colour below them.

use std::collections::BTreeMap;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use chasm_model::config::{
    Diagnostic, GhosttyTerminal, Severity, Source, TerminalColors, TerminalFont,
};

/// Ghostty's own colours, where neither the theme nor the config sets one.
const DEFAULT_BACKGROUND: [u8; 3] = [0x28, 0x2c, 0x34];
const DEFAULT_FOREGROUND: [u8; 3] = [0xff, 0xff, 0xff];
const DEFAULT_PALETTE: [[u8; 3]; 16] = [
    [0x1d, 0x1f, 0x21],
    [0xcc, 0x66, 0x66],
    [0xb5, 0xbd, 0x68],
    [0xf0, 0xc6, 0x74],
    [0x81, 0xa2, 0xbe],
    [0xb2, 0x94, 0xbb],
    [0x8a, 0xbe, 0xb7],
    [0xc5, 0xc8, 0xc6],
    [0x66, 0x66, 0x66],
    [0xd5, 0x4e, 0x53],
    [0xb9, 0xca, 0x4a],
    [0xe7, 0xc5, 0x47],
    [0x7a, 0xa6, 0xda],
    [0xc3, 0x97, 0xd8],
    [0x70, 0xc0, 0xb1],
    [0xea, 0xea, 0xea],
];
/// Ghostty's `font-size` where the config sets none.
pub const DEFAULT_FONT_SIZE: f32 = if cfg!(target_os = "macos") { 13. } else { 12. };
/// Ghostty's `unfocused-split-opacity` where the config sets none, and its
/// least.
pub const DEFAULT_SPLIT_OPACITY: f32 = 0.7;
const MIN_SPLIT_OPACITY: f32 = 0.15;
/// How much of the foreground an unset `selection-background` mixes into
/// the background. Ghostty swaps the two instead, which chasm can't: it
/// keeps the text's own colour under a selection.
const SELECTION_MIX: f32 = 0.3;
/// The most of a config or theme file read.
const LIMIT: u64 = 256 * 1024;

/// Where Ghostty's files are looked for.
#[derive(Clone, Debug)]
pub struct Env {
    pub home: PathBuf,
    /// The XDG config directory: `$XDG_CONFIG_HOME` or `~/.config`.
    pub xdg: PathBuf,
    /// Ghostty's bundled theme directories, searched after the user's.
    pub theme_dirs: Vec<PathBuf>,
}

impl Env {
    /// The places this process's environment points to: the bundled
    /// themes under `$GHOSTTY_RESOURCES_DIR`, else the app bundle on
    /// macOS and the XDG data directories on Linux.
    pub fn from_process(home: &Path, xdg: &Path) -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let theme_dirs = match var("GHOSTTY_RESOURCES_DIR") {
            Some(dir) => vec![PathBuf::from(dir).join("themes")],
            None if cfg!(target_os = "macos") => {
                let bundled = "Ghostty.app/Contents/Resources/ghostty/themes";
                vec![
                    Path::new("/Applications").join(bundled),
                    home.join("Applications").join(bundled),
                ]
            }
            None => {
                let data = var("XDG_DATA_DIRS")
                    .map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
                let mut dirs: Vec<PathBuf> = data
                    .split(':')
                    .map(PathBuf::from)
                    .filter(|dir| dir.is_absolute())
                    .collect();
                dirs.push(home.join(".local/share"));
                dirs.push(PathBuf::from("/snap/ghostty/current/share"));
                let mut seen = Vec::new();
                for dir in dirs {
                    let themes = dir.join("ghostty/themes");
                    if !seen.contains(&themes) {
                        seen.push(themes);
                    }
                }
                seen
            }
        };
        Self {
            home: home.to_owned(),
            xdg: xdg.to_owned(),
            theme_dirs,
        }
    }

    /// The default config files, in the order Ghostty loads them.
    pub fn config_files(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.xdg.join("ghostty")];
        if cfg!(target_os = "macos") {
            dirs.push(
                self.home
                    .join("Library/Application Support/com.mitchellh.ghostty"),
            );
        }
        dirs.iter()
            .flat_map(|dir| [dir.join("config"), dir.join("config.ghostty")])
            .collect()
    }

    fn user_themes(&self) -> PathBuf {
        self.xdg.join("ghostty/themes")
    }
}

/// The colour keys a config or theme sets, each `None` where unset.
#[derive(Clone, Debug, Default, PartialEq)]
struct Colors {
    background: Option<[u8; 3]>,
    foreground: Option<[u8; 3]>,
    bold: Option<[u8; 3]>,
    cursor: Option<[u8; 3]>,
    cursor_text: Option<[u8; 3]>,
    selection: Option<[u8; 3]>,
    palette: BTreeMap<u8, [u8; 3]>,
}

impl Colors {
    /// Applies `key = value` if it is a colour key; false otherwise.
    fn set(&mut self, key: &str, value: &str) -> bool {
        let slot = match key {
            "background" => &mut self.background,
            "foreground" => &mut self.foreground,
            "bold-color" => &mut self.bold,
            "cursor-color" => &mut self.cursor,
            "cursor-text" => &mut self.cursor_text,
            "selection-background" => &mut self.selection,
            "palette" => {
                if let Some((index, color)) = palette_entry(value) {
                    self.palette.insert(index, color);
                }
                return true;
            }
            _ => return false,
        };
        if let Some(color) = hex(value) {
            *slot = Some(color);
        } else if value.trim().is_empty() {
            *slot = None;
        }
        true
    }

    /// `over`'s colours where it sets them, else these.
    fn under(mut self, over: &Colors) -> Colors {
        let pick = |mine: &mut Option<[u8; 3]>, theirs: Option<[u8; 3]>| {
            if theirs.is_some() {
                *mine = theirs;
            }
        };
        pick(&mut self.background, over.background);
        pick(&mut self.foreground, over.foreground);
        pick(&mut self.bold, over.bold);
        pick(&mut self.cursor, over.cursor);
        pick(&mut self.cursor_text, over.cursor_text);
        pick(&mut self.selection, over.selection);
        self.palette
            .extend(over.palette.iter().map(|(i, c)| (*i, *c)));
        self
    }

    /// The colours a terminal paints with, Ghostty's own where unset.
    fn resolve(&self) -> TerminalColors {
        let background = self.background.unwrap_or(DEFAULT_BACKGROUND);
        let foreground = self.foreground.unwrap_or(DEFAULT_FOREGROUND);
        let mut ansi = DEFAULT_PALETTE;
        for (index, color) in &self.palette {
            if let Some(slot) = ansi.get_mut(usize::from(*index)) {
                *slot = *color;
            }
        }
        TerminalColors {
            foreground,
            background,
            bold: self.bold.unwrap_or(foreground),
            cursor: self.cursor.unwrap_or(foreground),
            cursor_text: self.cursor_text.unwrap_or(background),
            selection: (self.selection).unwrap_or_else(|| mix(background, foreground)),
            ansi,
        }
    }
}

fn mix(from: [u8; 3], to: [u8; 3]) -> [u8; 3] {
    let f =
        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * SELECTION_MIX).round() as u8;
    [f(from[0], to[0]), f(from[1], to[1]), f(from[2], to[2])]
}

/// What the config files say, before the theme is looked up.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// The files read, in the order they applied.
    pub files: Vec<PathBuf>,
    /// Every file whose change could change what is read: the default
    /// files and includes, read or not.
    pub watched: Vec<PathBuf>,
    /// `font-family` after the last empty one.
    pub font_family: Vec<String>,
    pub font_size: Option<f32>,
    /// `cursor-style-blink`; `None` when unset or blank.
    pub cursor_blink: Option<bool>,
    pub split_opacity: Option<f32>,
    /// `theme` as written.
    pub theme: Option<String>,
    colors: Colors,
    /// What couldn't be read or used, for the user to fix.
    pub problems: Vec<String>,
}

/// One `key = value` line; `None` for a blank line or a comment.
fn line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_matches([' ', '\t', '\r']);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once('=').unwrap_or((line, ""));
    let value = value.trim_matches([' ', '\t']);
    let value = unquote(value);
    Some((key.trim_matches([' ', '\t']), value))
}

/// `value` without the double quotes round it.
fn unquote(value: &str) -> &str {
    match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        Some(inner) if value.len() >= 2 => inner,
        _ => value,
    }
}

/// Reads the config files; `None` when there are none.
pub fn read(env: &Env) -> Option<Config> {
    let mut config = Config::default();
    let mut includes: Vec<(PathBuf, bool)> = Vec::new();
    for path in env.config_files() {
        config.watched.push(path.clone());
        if !path.exists() {
            continue;
        }
        config.load(&path, env, &mut includes);
    }
    if config.files.is_empty() && config.problems.is_empty() {
        return None;
    }
    // Includes load after every default file; one may name more.
    let mut i = 0;
    while let Some((path, optional)) = includes.get(i).cloned() {
        i += 1;
        if config.files.contains(&path) {
            continue;
        }
        if !config.watched.contains(&path) {
            config.watched.push(path.clone());
        }
        if !path.exists() {
            if !optional {
                (config.problems).push(format!("config-file {} not found", path.display()));
            }
            continue;
        }
        let mut more = Vec::new();
        config.load(&path, env, &mut more);
        includes.extend(more);
    }
    Some(config)
}

impl Config {
    /// Applies the file at `path`, adding the files it includes to
    /// `includes`.
    fn load(&mut self, path: &Path, env: &Env, includes: &mut Vec<(PathBuf, bool)>) {
        let Some(text) = read_file(path) else {
            (self.problems).push(format!("cannot read {}", path.display()));
            return;
        };
        self.files.push(path.to_owned());
        let dir = path.parent().unwrap_or(Path::new("/"));
        for (key, value) in text.lines().filter_map(line) {
            if self.colors.set(key, value) {
                continue;
            }
            match key {
                "config-file" => match include(value, dir, &env.home) {
                    Some(include) => includes.push(include),
                    None => includes.clear(),
                },
                "font-family" if value.is_empty() => self.font_family.clear(),
                "font-family" => self.font_family.push(value.to_owned()),
                "font-size" => self.font_size = number(value).filter(|n| *n > 0.),
                "cursor-style-blink" => self.cursor_blink = boolean(value),
                "unfocused-split-opacity" => {
                    self.split_opacity = match value.trim() {
                        "" => None,
                        v => number(v).map(|n| n.clamp(MIN_SPLIT_OPACITY, 1.)),
                    }
                }
                "theme" => self.theme = Some(value.to_owned()).filter(|v| !v.trim().is_empty()),
                _ => {}
            }
        }
    }

    /// Looks up the theme and builds the colours for each appearance.
    pub fn terminal(&self, env: &Env) -> (GhosttyTerminal, Vec<PathBuf>, Vec<String>) {
        let mut watched = Vec::new();
        let mut problems = Vec::new();
        let (dark, light) = match self.theme.as_deref().map(theme_pair) {
            None => (Colors::default(), None),
            Some(None) => {
                problems.push(format!(
                    "theme {:?} names neither one theme nor light:X,dark:Y",
                    self.theme.as_deref().unwrap_or_default()
                ));
                (Colors::default(), None)
            }
            Some(Some((light, dark))) => {
                let mut find = |name: &str| match theme(name, env, &mut watched) {
                    Some(colors) => colors,
                    None => {
                        problems.push(format!(
                            "theme {name:?} not found; using Ghostty's default colours"
                        ));
                        Colors::default()
                    }
                };
                let dark_colors = find(&dark);
                let light_colors = (light != dark).then(|| find(&light));
                (dark_colors, light_colors)
            }
        };
        let dark = dark.under(&self.colors).resolve();
        let light = light.map_or(dark, |light| light.under(&self.colors).resolve());
        let terminal = GhosttyTerminal {
            files: self.files.iter().map(|p| p.display().to_string()).collect(),
            theme: self.theme.clone(),
            dark,
            light,
        };
        (terminal, watched, problems)
    }
}

/// A `config-file` value: its path from `dir` and whether it may be
/// missing; `None` for an empty value, which clears the list.
fn include(value: &str, dir: &Path, home: &Path) -> Option<(PathBuf, bool)> {
    if value.is_empty() {
        return None;
    }
    let (value, optional) = match value.strip_prefix('?') {
        Some(rest) => (rest, true),
        None => (value, false),
    };
    let value = unquote(value);
    let path = match value.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => dir.join(value),
    };
    Some((path, optional))
}

/// `theme`'s value as `(light, dark)`: one name for both, or
/// `light:X,dark:Y` in either order. `None` when the pair is malformed.
fn theme_pair(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    if !value.contains([',', ':', '=']) {
        return Some((value.to_owned(), value.to_owned()));
    }
    let (mut light, mut dark) = (None, None);
    for part in value.split(',') {
        let (slot, name) = part.split_once(':')?;
        let name = name.trim();
        let name = unquote(name);
        if name.is_empty() {
            return None;
        }
        match slot.trim() {
            "light" => light = Some(name.to_owned()),
            "dark" => dark = Some(name.to_owned()),
            _ => return None,
        }
    }
    Some((light?, dark?))
}

/// The colours of the theme `name`, noting the files it was looked for
/// in that can change in `watched`.
fn theme(name: &str, env: &Env, watched: &mut Vec<PathBuf>) -> Option<Colors> {
    let name = name.trim();
    let path = match name.strip_prefix("~/") {
        Some(rest) => Some(env.home.join(rest)),
        None if Path::new(name).is_absolute() => Some(PathBuf::from(name)),
        // A name is a file in a theme directory, never a path into one.
        None if name.contains('/') || name == "." || name == ".." => return None,
        None => None,
    };
    let candidates = match path {
        Some(path) => vec![path],
        None => std::iter::once(env.user_themes())
            .chain(env.theme_dirs.iter().cloned())
            .map(|dir| dir.join(name))
            .collect(),
    };
    // A user theme added later shadows the bundled one.
    watched.push(candidates[0].clone());
    let found = candidates.into_iter().find(|path| path.is_file())?;
    if !watched.contains(&found) {
        watched.push(found.clone());
    }
    let text = read_file(&found)?;
    let mut colors = Colors::default();
    for (key, value) in text.lines().filter_map(line) {
        colors.set(key, value);
    }
    Some(colors)
}

/// `#rgb`, `#rrggbb` or `rrggbb`.
pub(crate) fn hex(value: &str) -> Option<[u8; 3]> {
    let value = value.trim();
    let digits = value.strip_prefix('#').unwrap_or(value);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |s: &str| u8::from_str_radix(s, 16).ok();
    match digits.len() {
        3 if value.starts_with('#') => {
            let one = |i: usize| byte(&digits[i..=i]).map(|v| v * 17);
            Some([one(0)?, one(1)?, one(2)?])
        }
        6 => Some([
            byte(&digits[0..2])?,
            byte(&digits[2..4])?,
            byte(&digits[4..6])?,
        ]),
        _ => None,
    }
}

/// `palette = N=#rrggbb`, `N` decimal or `0x`, `0o`, `0b` prefixed.
fn palette_entry(value: &str) -> Option<(u8, [u8; 3])> {
    let (index, color) = value.split_once('=')?;
    let index = index.trim_matches([' ', '\t']).replace('_', "");
    let index = match index.get(..2).map(str::to_ascii_lowercase).as_deref() {
        Some("0x") => u8::from_str_radix(&index[2..], 16),
        Some("0o") => u8::from_str_radix(&index[2..], 8),
        Some("0b") => u8::from_str_radix(&index[2..], 2),
        _ => index.parse(),
    }
    .ok()?;
    Some((index, hex(color)?))
}

fn number(value: &str) -> Option<f32> {
    value.trim().parse::<f32>().ok().filter(|n| n.is_finite())
}

/// Ghostty's booleans: `true`, `t`, `T`, `1` and their opposites.
fn boolean(value: &str) -> Option<bool> {
    match value.trim() {
        "true" | "t" | "T" | "1" => Some(true),
        "false" | "f" | "F" | "0" => Some(false),
        _ => None,
    }
}

/// Only reads small regular files. Checks again after opening and bounds
/// the read in case the path is replaced or the file grows.
pub(crate) fn read_file(path: &Path) -> Option<String> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut options = std::fs::File::options();
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    let file = options.read(true).open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let bytes = file.take(LIMIT + 1).read_to_string(&mut text).ok()?;
    (bytes <= LIMIT as usize).then_some(text)
}

impl crate::Merge<'_> {
    /// Applies `terminal.theme: ghostty`: Ghostty's colours, and its values
    /// for the keys chasm's file leaves unset, or a warning without a
    /// config. Returns the files to watch.
    pub(crate) fn follow_ghostty(&mut self, env: &Env, config: Option<&Config>) -> Vec<PathBuf> {
        const KEY: &str = "terminal.theme";
        let line = self.lines.get(KEY).copied();
        let mut warn = |message: String| {
            self.diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                line,
                key: Some(KEY.to_owned()),
                message,
                file: None,
            })
        };
        let Some(config) = config else {
            let mut dirs: Vec<String> = Vec::new();
            for file in env.config_files() {
                let dir = tilde(file.parent().unwrap_or(&file), &env.home);
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
            warn(format!(
                "no Ghostty config in {}; terminals use the app theme's colours",
                dirs.join(" or ")
            ));
            return env.config_files();
        };
        let (terminal, theme_files, problems) = config.terminal(env);
        for problem in config.problems.iter().chain(&problems) {
            warn(format!("Ghostty: {problem}"));
        }
        let mut watched = config.watched.clone();
        watched.extend(
            theme_files
                .into_iter()
                .filter(|p| !config.watched.contains(p)),
        );
        self.config.terminal.ghostty = Some(Box::new(terminal));
        let mut inherit = |key: &'static str, apply: &mut dyn FnMut(&mut crate::Config)| {
            if !self.sources.contains_key(key) {
                apply(&mut self.config);
                self.sources.insert(key, Source::Ghostty);
            }
        };
        inherit("terminal.font_size", &mut |c| {
            let size = config.font_size.unwrap_or(DEFAULT_FONT_SIZE);
            c.terminal.font.size = size.clamp(TerminalFont::MIN_SIZE, TerminalFont::MAX_SIZE);
        });
        inherit("terminal.line_height", &mut |c| {
            c.terminal.font.line_height = TerminalFont::MIN_LINE_HEIGHT;
        });
        inherit("terminal.cursor_blink", &mut |c| {
            c.terminal.cursor_blink = config.cursor_blink != Some(false);
        });
        inherit("ui.inactive_pane_opacity", &mut |c| {
            c.ui.inactive_pane_opacity = config.split_opacity.unwrap_or(DEFAULT_SPLIT_OPACITY);
        });
        watched
    }
}

/// `path` with the home directory written `~`.
fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_as_ghostty_writes_them() {
        assert_eq!(hex("#1e1e2e"), Some([0x1e, 0x1e, 0x2e]));
        assert_eq!(hex("1E1E2E"), Some([0x1e, 0x1e, 0x2e]));
        assert_eq!(hex("#fff"), Some([0xff, 0xff, 0xff]));
        assert_eq!(hex("fff"), None);
        assert_eq!(hex("red"), None);
        assert_eq!(palette_entry("0=#000000"), Some((0, [0, 0, 0])));
        assert_eq!(palette_entry(" 0x0f = #ffffff"), Some((15, [255; 3])));
        assert_eq!(palette_entry("0b1=#014589"), Some((1, [1, 69, 137])));
        assert_eq!(palette_entry("256=#000000"), None);
        assert_eq!(palette_entry("-1=#000000"), None);
    }

    #[test]
    fn lines_strip_comments_and_quotes() {
        assert_eq!(line("  # theme = x"), None);
        assert_eq!(line(""), None);
        assert_eq!(
            line("font-family = \"Iosevka Term\""),
            Some(("font-family", "Iosevka Term"))
        );
        assert_eq!(
            line("background=#000000 # not a comment"),
            Some(("background", "#000000 # not a comment"))
        );
        assert_eq!(line("cursor-style-blink"), Some(("cursor-style-blink", "")));
    }

    #[test]
    fn theme_values_name_one_theme_or_a_pair() {
        let pair = |l: &str, d: &str| Some((l.to_owned(), d.to_owned()));
        assert_eq!(theme_pair("Dracula"), pair("Dracula", "Dracula"));
        assert_eq!(
            theme_pair("dark:Rose Pine, light:Rose Pine Dawn"),
            pair("Rose Pine Dawn", "Rose Pine")
        );
        assert_eq!(theme_pair("light:A"), None);
        assert_eq!(theme_pair("light:A,dusk:B"), None);
        assert_eq!(theme_pair("light:,dark:B"), None);
    }

    #[test]
    fn includes_resolve_against_their_file() {
        let home = Path::new("/home/u");
        let dir = Path::new("/home/u/.config/ghostty");
        assert_eq!(
            include("colors", dir, home),
            Some((dir.join("colors"), false))
        );
        assert_eq!(
            include("?~/extra.conf", dir, home),
            Some((home.join("extra.conf"), true))
        );
        assert_eq!(
            include("?\"/abs/x\"", dir, home),
            Some((PathBuf::from("/abs/x"), true))
        );
        assert_eq!(include("", dir, home), None);
    }
}
