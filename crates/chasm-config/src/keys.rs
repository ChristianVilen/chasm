//! `keys`: the window's key bindings. A key is bound to a built-in command,
//! to a popup of `popups`, or to `none`, which unbinds it.
//!
//! ```yaml
//! keys:
//!   prefix_key: ctrl-f
//!   prefix:            # after the prefix, as tmux's `bind`
//!     ctrl-f: popup files
//!     x: none
//!   direct:            # without it, as `bind -n`
//!     cmd-shift-e: popup workmux
//! ```
//!
//! The built-in bindings ([`DEFAULT_PREFIX`], [`DEFAULT_DIRECT`]) are the
//! base the file's entries merge over.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What a key does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyBinding {
    /// A built-in command, by its name in [`COMMAND_NAMES`].
    Command(String),
    /// A popup of `popups`, with `args` appended to its command.
    Popup { name: String, args: String },
    /// Nothing: the key is unbound.
    None,
}

/// `keys`, as the file sets it: only what it names, over the built-in
/// bindings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    /// `keys.prefix_key`: the key that arms the prefix. Default `ctrl-f`.
    pub prefix_key: String,
    /// `keys.prefix.<key>`.
    pub prefix: BTreeMap<String, KeyBinding>,
    /// `keys.direct.<key>`.
    pub direct: BTreeMap<String, KeyBinding>,
    /// The line of each `prefix` entry in the file, by the key's
    /// [`canonical`] spelling.
    pub prefix_lines: BTreeMap<String, u32>,
    /// The line of each `direct` entry in the file, by canonical key.
    pub direct_lines: BTreeMap<String, u32>,
}

pub const DEFAULT_PREFIX_KEY: &str = "ctrl-f";

impl Default for Keys {
    fn default() -> Self {
        Self {
            prefix_key: DEFAULT_PREFIX_KEY.to_owned(),
            prefix: BTreeMap::new(),
            direct: BTreeMap::new(),
            prefix_lines: BTreeMap::new(),
            direct_lines: BTreeMap::new(),
        }
    }
}

impl Keys {
    /// The line of the file's entry for `key`, in the `direct` table or
    /// the `prefix` one, however the key is spelled.
    pub fn line_of(&self, direct: bool, key: &str) -> Option<u32> {
        let lines = if direct {
            &self.direct_lines
        } else {
            &self.prefix_lines
        };
        lines.get(&canonical(key)).copied()
    }

    /// Every key bound after the prefix: the built-ins with the file's
    /// entries over them, unbound ones left out.
    pub fn prefix_bindings(&self) -> Vec<(String, KeyBinding)> {
        overlay(DEFAULT_PREFIX, &self.prefix)
    }

    /// Every key bound without the prefix.
    pub fn direct_bindings(&self) -> Vec<(String, KeyBinding)> {
        overlay(DEFAULT_DIRECT, &self.direct)
    }
}

fn overlay(
    defaults: &[(&str, &str)],
    user: &BTreeMap<String, KeyBinding>,
) -> Vec<(String, KeyBinding)> {
    let user_keys: Vec<(String, &KeyBinding)> =
        user.iter().map(|(k, b)| (canonical(k), b)).collect();
    let mut out: Vec<(String, KeyBinding)> = defaults
        .iter()
        .filter(|(key, _)| {
            let key = canonical(key);
            !user_keys.iter().any(|(k, _)| *k == key)
        })
        .map(|(key, name)| ((*key).to_owned(), KeyBinding::Command((*name).to_owned())))
        .collect();
    out.extend(
        user.iter()
            .filter(|(_, b)| **b != KeyBinding::None)
            .map(|(k, b)| (k.clone(), b.clone())),
    );
    out
}

/// The commands a key can name, a contract of the config file.
pub const COMMAND_NAMES: &[&str] = &[
    "new-shell-tab",
    "new-shell-in",
    "new-agent-tab",
    "new-agent-in",
    "split-right",
    "split-down",
    "split-agent-right",
    "split-agent-down",
    "next-tab",
    "prev-tab",
    "tab-1",
    "tab-2",
    "tab-3",
    "tab-4",
    "tab-5",
    "tab-6",
    "tab-7",
    "tab-8",
    "tab-9",
    "last-tab",
    "choose-window",
    "rename-tab",
    "close-tab",
    "close-pane",
    "close-terminal",
    "next-line",
    "prev-line",
    "line-1",
    "line-2",
    "line-3",
    "line-4",
    "line-5",
    "line-6",
    "line-7",
    "line-8",
    "line-9",
    "focus-left",
    "focus-down",
    "focus-up",
    "focus-right",
    "next-pane",
    "prev-pane",
    "toggle-zoom",
    "swap-prev",
    "swap-next",
    "swap-left",
    "swap-down",
    "swap-up",
    "swap-right",
    "rotate-panes",
    "resize-left",
    "resize-down",
    "resize-up",
    "resize-right",
    "toggle-popup",
    "send-prefix",
    "next-attention",
    "search",
    "open-in-editor",
    "remove-worktree",
    "clean-up-worktrees",
    "rebase-worktree",
    "copy-branch-name",
    "rename-session",
    "copy-debug-info",
    "toggle-focus",
    "toggle-changes",
    "show-processes",
    "open-port",
    "stop-process",
    "maximise-changes",
    "new-worktree",
    "open-config",
    "command-palette",
    "switch-profile",
];

/// The keys the armed prefix takes by default, and what each runs. A
/// shifted symbol is written as the symbol, so it matches whatever keys
/// type it.
pub const DEFAULT_PREFIX: &[(&str, &str)] = &[
    ("c", "new-shell-tab"),
    ("ctrl-o", "new-shell-in"),
    ("shift-c", "new-shell-in"),
    ("t", "new-agent-tab"),
    ("v", "split-right"),
    ("%", "split-right"),
    ("s", "split-down"),
    ("\"", "split-down"),
    ("shift-v", "split-agent-right"),
    ("shift-s", "split-agent-down"),
    ("n", "next-tab"),
    ("shift-n", "prev-tab"),
    ("1", "tab-1"),
    ("2", "tab-2"),
    ("3", "tab-3"),
    ("4", "tab-4"),
    ("5", "tab-5"),
    ("6", "tab-6"),
    ("7", "tab-7"),
    ("8", "tab-8"),
    ("9", "tab-9"),
    ("tab", "last-tab"),
    ("w", "choose-window"),
    (",", "rename-tab"),
    ("&", "close-tab"),
    ("x", "close-pane"),
    ("(", "prev-line"),
    (")", "next-line"),
    ("h", "focus-left"),
    ("j", "focus-down"),
    ("k", "focus-up"),
    ("l", "focus-right"),
    ("left", "focus-left"),
    ("down", "focus-down"),
    ("up", "focus-up"),
    ("right", "focus-right"),
    ("o", "next-pane"),
    ("z", "toggle-zoom"),
    ("{", "swap-prev"),
    ("}", "swap-next"),
    ("shift-h", "swap-left"),
    ("shift-j", "swap-down"),
    ("shift-k", "swap-up"),
    ("shift-l", "swap-right"),
    ("<", "resize-left"),
    (">", "resize-right"),
    ("-", "resize-up"),
    ("+", "resize-down"),
    ("p", "toggle-popup"),
    ("a", "send-prefix"),
    ("space", "next-attention"),
    ("shift-f", "toggle-focus"),
    ("e", "open-in-editor"),
    ("shift-x", "remove-worktree"),
    ("shift-w", "clean-up-worktrees"),
    ("d", "toggle-changes"),
    ("shift-d", "maximise-changes"),
    (":", "command-palette"),
    ("ctrl-p", "switch-profile"),
];

/// The keys that run a command without the prefix. Each has ⌘, which a
/// terminal never takes, or ⌥ with a digit.
pub const DEFAULT_DIRECT: &[(&str, &str)] = &[
    ("cmd-d", "split-right"),
    ("shift-cmd-d", "split-down"),
    ("ctrl-cmd-h", "focus-left"),
    ("ctrl-cmd-j", "focus-down"),
    ("ctrl-cmd-k", "focus-up"),
    ("ctrl-cmd-l", "focus-right"),
    ("ctrl-cmd-left", "focus-left"),
    ("ctrl-cmd-down", "focus-down"),
    ("ctrl-cmd-up", "focus-up"),
    ("ctrl-cmd-right", "focus-right"),
    ("alt-cmd-left", "focus-left"),
    ("alt-cmd-down", "focus-down"),
    ("alt-cmd-up", "focus-up"),
    ("alt-cmd-right", "focus-right"),
    ("cmd-]", "next-pane"),
    ("cmd-[", "prev-pane"),
    ("ctrl-cmd-z", "toggle-zoom"),
    ("shift-cmd-enter", "toggle-zoom"),
    ("shift-ctrl-cmd-h", "resize-left"),
    ("shift-ctrl-cmd-j", "resize-down"),
    ("shift-ctrl-cmd-k", "resize-up"),
    ("shift-ctrl-cmd-l", "resize-right"),
    ("shift-ctrl-cmd-left", "resize-left"),
    ("shift-ctrl-cmd-down", "resize-down"),
    ("shift-ctrl-cmd-up", "resize-up"),
    ("shift-ctrl-cmd-right", "resize-right"),
    ("cmd-w", "close-pane"),
    ("cmd-k", "search"),
    ("cmd-o", "open-in-editor"),
    ("cmd-n", "new-worktree"),
    ("shift-cmd-p", "command-palette"),
    ("cmd-1", "line-1"),
    ("cmd-2", "line-2"),
    ("cmd-3", "line-3"),
    ("cmd-4", "line-4"),
    ("cmd-5", "line-5"),
    ("cmd-6", "line-6"),
    ("cmd-7", "line-7"),
    ("cmd-8", "line-8"),
    ("cmd-9", "line-9"),
    ("alt-1", "line-1"),
    ("alt-2", "line-2"),
    ("alt-3", "line-3"),
    ("alt-4", "line-4"),
    ("alt-5", "line-5"),
    ("alt-6", "line-6"),
    ("alt-7", "line-7"),
    ("alt-8", "line-8"),
    ("alt-9", "line-9"),
];

/// Keys a terminal or the composer takes for itself; a direct binding
/// of one hides it.
pub const PANE_KEYS: &[&str] = &["cmd-v", "cmd-c", "cmd-x", "cmd-a", "cmd-z", "shift-cmd-z"];

/// Keys that can't be the prefix: it would break copy, paste, quit and the
/// like.
const UNUSABLE_PREFIX: &[&str] = &[
    "cmd-v", "cmd-c", "cmd-x", "cmd-a", "cmd-z", "cmd-q", "cmd-w", "cmd-h", "cmd-m",
];

/// `key` in one spelling: modifiers in a fixed order, lower case. `None`
/// if it isn't a key as `Keystroke::parse` reads it.
pub fn parse_key(key: &str) -> Result<Canonical, String> {
    let bad = || format!("expected a key like ctrl-f or cmd-shift-e, not {key:?}");
    if key.is_empty() || key.trim() != key {
        return Err(bad());
    }
    // The key itself is the last part, or `-` when it ends in a dash.
    let (mods, last) = match key.strip_suffix('-') {
        Some("") => ("", "-"),
        Some(rest) if rest.ends_with('-') => (rest.trim_end_matches('-'), "-"),
        Some(rest) => (rest, "-"),
        None => match key.rsplit_once('-') {
            Some((mods, last)) => (mods, last),
            None => ("", key),
        },
    };
    let mut out = Canonical {
        ctrl: false,
        alt: false,
        shift: false,
        cmd: false,
        fn_: false,
        key: last.to_owned(),
    };
    if !mods.is_empty() {
        for m in mods.split('-') {
            match m {
                "ctrl" | "control" => out.ctrl = true,
                "alt" | "option" => out.alt = true,
                "shift" => out.shift = true,
                "cmd" | "super" | "win" => out.cmd = true,
                "fn" => out.fn_ = true,
                _ => return Err(bad()),
            }
        }
    }
    if last.is_empty()
        || (last.chars().count() > 1 && !last.chars().all(|c| c.is_ascii_alphanumeric()))
    {
        return Err(bad());
    }
    if last.chars().count() > 1 {
        out.key = last.to_ascii_lowercase();
    }
    Ok(out)
}

/// A key with its modifiers separated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Canonical {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
    pub fn_: bool,
    pub key: String,
}

/// The one spelling of `key` equal keys share; `key` itself if it isn't
/// valid.
pub fn canonical(key: &str) -> String {
    match parse_key(key) {
        Ok(c) => {
            let mut s = String::new();
            for (on, name) in [
                (c.ctrl, "ctrl-"),
                (c.alt, "alt-"),
                (c.shift, "shift-"),
                (c.cmd, "cmd-"),
                (c.fn_, "fn-"),
            ] {
                if on {
                    s.push_str(name);
                }
            }
            s.push_str(&c.key);
            s
        }
        Err(_) => key.to_owned(),
    }
}

/// Whether `key` is fit to be the prefix: it has ⌃, ⌥ or ⌘ and isn't one
/// the app needs.
pub fn check_prefix_key(key: &str) -> Result<(), String> {
    let c = parse_key(key)?;
    if !(c.ctrl || c.alt || c.cmd) {
        return Err(format!(
            "{key:?} would take a plain key as the prefix; use one with ctrl, alt or cmd"
        ));
    }
    if UNUSABLE_PREFIX.contains(&canonical(key).as_str()) {
        return Err(format!("{key:?} can't be the prefix: the app needs it"));
    }
    Ok(())
}

/// What a binding's text says: `none`, `popup <name> [args…]`, or a
/// command's name.
pub fn parse_binding(text: &str) -> Result<KeyBinding, String> {
    let text = text.trim();
    if text == "none" {
        return Ok(KeyBinding::None);
    }
    let (word, rest) = text
        .split_once(char::is_whitespace)
        .map_or((text, ""), |(w, r)| (w, r.trim()));
    if word == "popup" {
        let (name, args) = rest
            .split_once(char::is_whitespace)
            .map_or((rest, ""), |(n, a)| (n, a.trim()));
        if name.is_empty() {
            return Err("expected `popup <name>`".to_owned());
        }
        return Ok(KeyBinding::Popup {
            name: name.to_owned(),
            args: args.to_owned(),
        });
    }
    if COMMAND_NAMES.contains(&text) {
        return Ok(KeyBinding::Command(text.to_owned()));
    }
    let mut message = format!("expected a command, `popup <name>` or `none`, not {text:?}");
    if let Some(near) = nearest_command(text) {
        message.push_str(&format!("; did you mean {near}?"));
    }
    Err(message)
}

/// The command named closest to `text`, if within [`NEAR`] edits.
fn nearest_command(text: &str) -> Option<&'static str> {
    COMMAND_NAMES
        .iter()
        .map(|name| (edit_distance(text, name), *name))
        .filter(|(distance, _)| *distance <= NEAR)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, name)| name)
}

/// How many edits apart a misspelt command and the one meant may be.
const NEAR: usize = 3;

/// The Levenshtein distance between `a` and `b`.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != *cb))
                .min(above + 1)
                .min(row[j] + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

/// `key` as a keycap label: `ctrl-o` is `⌃O`, `shift-n` is `N`, `space`
/// is `Space`.
pub fn display_key(key: &str) -> String {
    let Ok(parsed) = parse_key(key) else {
        return key.to_owned();
    };
    let mut out = String::new();
    let letter = parsed.key.chars().count() == 1;
    let bare_shift = parsed.shift && letter && !(parsed.ctrl || parsed.alt || parsed.cmd);
    for (on, symbol) in [
        (parsed.ctrl, "⌃"),
        (parsed.alt, "⌥"),
        (parsed.shift && !bare_shift, "⇧"),
        (parsed.cmd, "⌘"),
    ] {
        if on {
            out.push_str(symbol);
        }
    }
    out.push_str(&match parsed.key.as_str() {
        "space" => "Space".to_owned(),
        "tab" => "⇥".to_owned(),
        "enter" => "↩".to_owned(),
        "escape" => "Esc".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        // A bare letter is shown as typed; with a modifier it's a capital.
        other
            if other.chars().count() == 1
                && (parsed.shift || parsed.ctrl || parsed.alt || parsed.cmd) =>
        {
            other.to_uppercase()
        }
        other => other.to_owned(),
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_read_and_spelled_one_way() {
        assert_eq!(canonical("cmd-shift-e"), canonical("shift-cmd-e"));
        assert_eq!(canonical("ctrl-f"), "ctrl-f");
        assert_eq!(canonical("ctrl--"), "ctrl--");
        assert!(parse_key("ctrl-").is_ok());
        assert!(parse_key("hyper-f").is_err());
        assert!(parse_key("").is_err());
        assert!(parse_key("ctrl-f ").is_err());
    }

    #[test]
    fn defaults_name_commands_and_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for (key, name) in DEFAULT_PREFIX {
            assert!(COMMAND_NAMES.contains(name), "{name}");
            assert!(parse_key(key).is_ok(), "{key}");
            assert!(seen.insert(canonical(key)), "{key} twice");
        }
        seen.clear();
        for (key, name) in DEFAULT_DIRECT {
            assert!(COMMAND_NAMES.contains(name), "{name}");
            assert!(seen.insert(canonical(key)), "{key} twice");
        }
    }

    #[test]
    fn the_prefix_key_must_be_usable() {
        assert!(check_prefix_key("ctrl-f").is_ok());
        assert!(check_prefix_key("ctrl-space").is_ok());
        assert!(check_prefix_key("f").is_err());
        assert!(check_prefix_key("shift-f").is_err());
        assert!(check_prefix_key("cmd-v").is_err());
        assert!(check_prefix_key("cmd-q").is_err());
    }

    #[test]
    fn bindings_read_each_form() {
        assert_eq!(parse_binding("none"), Ok(KeyBinding::None));
        assert_eq!(
            parse_binding("split-right"),
            Ok(KeyBinding::Command("split-right".into()))
        );
        assert_eq!(
            parse_binding("popup files  --zoxide -d"),
            Ok(KeyBinding::Popup {
                name: "files".into(),
                args: "--zoxide -d".into()
            })
        );
        assert!(parse_binding("popup").is_err());
        assert!(parse_binding("nope").is_err());
    }

    #[test]
    fn a_misspelt_command_suggests_the_nearest() {
        assert_eq!(
            parse_binding("toggle-chnages"),
            Err(
                "expected a command, `popup <name>` or `none`, not \"toggle-chnages\"; \
                 did you mean toggle-changes?"
                    .to_owned()
            )
        );
        assert_eq!(nearest_command("split-rite"), Some("split-right"));
        assert_eq!(nearest_command("sing"), None);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
    }

    #[test]
    fn keys_are_labelled_as_keycaps() {
        assert_eq!(display_key("ctrl-o"), "⌃O");
        assert_eq!(display_key("shift-n"), "N");
        assert_eq!(display_key("space"), "Space");
        assert_eq!(display_key("tab"), "⇥");
        assert_eq!(display_key("cmd-shift-e"), "⇧⌘E");
        assert_eq!(display_key("ctrl-space"), "⌃Space");
        assert_eq!(display_key("&"), "&");
        assert_eq!(display_key("f"), "f");
        assert_eq!(display_key("shift-f"), "F");
    }

    #[test]
    fn the_file_merges_over_the_built_ins() {
        let mut keys = Keys::default();
        keys.prefix.insert("x".into(), KeyBinding::None);
        keys.prefix.insert(
            "ctrl-f".into(),
            KeyBinding::Popup {
                name: "files".into(),
                args: String::new(),
            },
        );
        keys.prefix
            .insert("shift-v".into(), KeyBinding::Command("toggle-zoom".into()));
        let bound = keys.prefix_bindings();
        assert!(!bound.iter().any(|(k, _)| k == "x"));
        assert!(bound.iter().any(|(k, _)| k == "ctrl-f"));
        assert_eq!(bound.iter().filter(|(k, _)| k == "shift-v").count(), 1);
        assert!(bound.contains(&("shift-v".into(), KeyBinding::Command("toggle-zoom".into()))));
        assert!(bound.contains(&("c".into(), KeyBinding::Command("new-shell-tab".into()))));
    }
}
