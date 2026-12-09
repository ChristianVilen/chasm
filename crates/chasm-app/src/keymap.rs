//! The effective key bindings: chasm-config's built-in tables with the
//! file's `keys` over them, as the window uses them.
//!
//! The prefix's next key is looked up here ([`Keymap::command`]); the
//! prefix key and the direct keys are bound in gpui ([`apply`]), which
//! keeps what it bound so a changed config unbinds what it dropped.

use std::collections::HashSet;

use std::rc::Rc;

pub use chasm_config::display_key;
use chasm_config::{KeyBinding, canonical, parse_key};
use chasm_protocol::Interaction;
use chasm_protocol::layout::{Axis, Direction};
use gpui::{
    Action, App, Global, KeyBinding as GpuiBinding, KeyBindingContextPredicate,
    KeybindingKeystroke, Keystroke, NoAction, OperatingSystem, SharedString,
};

use crate::prefix::{ArmPrefix, Cmd, Run};

/// Where a key bound by [`apply`] works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    /// The shell, a terminal included, the composer and History's search.
    Everywhere,
    /// The same but a terminal, whose program owns ⌥ chords.
    NotTerminal,
}

/// A popup a key runs: its name in `popups` and the arguments appended to
/// its command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub name: String,
    pub args: String,
}

/// A key that runs a command, and where the config file set it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bound {
    /// The key as written, which is after the prefix unless `direct`.
    pub key: String,
    pub direct: bool,
    /// The config line that set it; `None` for a built-in key.
    pub line: Option<u32>,
}

/// A built-in key of a command that the config file took away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lost {
    pub key: String,
    pub direct: bool,
    /// The line that took it.
    pub line: u32,
    /// What the key runs now: a command's name or `popup <name>`; `None`
    /// if the file unbound it.
    pub now: Option<String>,
}

/// The keys of the window.
#[derive(Clone, Debug)]
pub struct Keymap {
    /// The key that arms the prefix, as written.
    pub prefix_key: String,
    prefix: Vec<(String, KeybindingKeystroke, Cmd, Option<u32>)>,
    direct: Vec<(String, Cmd, Option<u32>)>,
    /// The built-in keys the file took away, with the name of the
    /// command each was bound to.
    lost: Vec<(&'static str, Lost)>,
    /// What `Cmd::Popup(n)` runs, by `n`.
    pub calls: Vec<Call>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::new(&Interaction::default())
    }
}

impl Keymap {
    pub fn new(config: &Interaction) -> Self {
        let mut calls = Vec::new();
        let mut cmd_of = |binding: &KeyBinding| match binding {
            KeyBinding::Command(name) => Cmd::from_name(name),
            KeyBinding::Popup { name, args } => {
                calls.push(Call {
                    name: name.clone(),
                    args: args.clone(),
                });
                u16::try_from(calls.len() - 1).ok().map(Cmd::Popup)
            }
            KeyBinding::None => None,
        };
        let mut prefix = Vec::new();
        for (key, binding) in config.keys.prefix_bindings() {
            let (Some(cmd), Ok(parsed)) = (
                cmd_of(&binding),
                Keystroke::parse_with_os(&key, OperatingSystem::Mac),
            ) else {
                continue;
            };
            let line = config.keys.line_of(false, &key);
            prefix.push((key, KeybindingKeystroke::from_keystroke(parsed), cmd, line));
        }
        // ⌃F f is kept for the file picker until something is bound to it.
        let f = |k: &str| canonical(k) == "f";
        if !config.keys.prefix.keys().any(|k| f(k)) {
            let parsed = Keystroke::parse_with_os("f", OperatingSystem::Mac).expect("a key");
            prefix.push((
                "f".to_owned(),
                KeybindingKeystroke::from_keystroke(parsed),
                Cmd::Reserved("This key isn't bound; bind it under keys.prefix."),
                None,
            ));
        }
        let direct = config
            .keys
            .direct_bindings()
            .into_iter()
            .filter_map(|(key, binding)| {
                let line = config.keys.line_of(true, &key);
                Some((key, cmd_of(&binding)?, line))
            })
            .collect();
        Self {
            prefix_key: config.keys.prefix_key.clone(),
            prefix,
            direct,
            lost: lost_keys(&config.keys),
            calls,
        }
    }

    /// The command the armed prefix's next key runs, if any, matched as a
    /// binding is, so a shifted symbol matches by the character it types.
    pub fn command(&self, keystroke: &Keystroke) -> Option<Cmd> {
        self.prefix
            .iter()
            .find_map(|(_, key, cmd, _)| keystroke.should_match(key).then_some(*cmd))
    }

    /// The keys that run `cmd` after the prefix, as written.
    pub fn keys_of(&self, cmd: Cmd) -> impl Iterator<Item = &str> {
        self.prefix
            .iter()
            .filter(move |(_, _, c, _)| *c == cmd)
            .map(|(k, _, _, _)| k.as_str())
    }

    /// Every key that runs `cmd`, the direct keys first.
    pub fn bound_to(&self, cmd: Cmd) -> Vec<Bound> {
        self.bound(|c| c == cmd)
    }

    /// Every key that runs the popup named `name`, the direct keys first.
    pub fn bound_to_popup(&self, name: &str) -> Vec<Bound> {
        self.bound(|c| self.call(c).is_some_and(|call| call.name == name))
    }

    fn bound(&self, is: impl Fn(Cmd) -> bool) -> Vec<Bound> {
        let direct = self
            .direct
            .iter()
            .filter(|(_, c, _)| is(*c))
            .map(|(key, _, line)| Bound {
                key: key.clone(),
                direct: true,
                line: *line,
            });
        let prefix = self
            .prefix
            .iter()
            .filter(|(_, _, c, _)| is(*c))
            .map(|(key, _, _, line)| Bound {
                key: key.clone(),
                direct: false,
                line: *line,
            });
        direct.chain(prefix).collect()
    }

    /// The built-in keys of the command named `name` that the config file
    /// took away or gave to another command.
    pub fn lost_of(&self, name: &str) -> Vec<Lost> {
        (self.lost.iter())
            .filter(|(was, _)| *was == name)
            .map(|(_, lost)| lost.clone())
            .collect()
    }

    /// Every key bound after the prefix, with its command.
    pub fn prefix_keys(&self) -> impl Iterator<Item = (&str, Cmd)> {
        self.prefix.iter().map(|(k, _, c, _)| (k.as_str(), *c))
    }

    /// The popup `cmd` runs, if it is one.
    pub fn call(&self, cmd: Cmd) -> Option<&Call> {
        match cmd {
            Cmd::Popup(n) => self.calls.get(usize::from(n)),
            _ => None,
        }
    }
}

/// The built-in keys `keys` overrides, with what the file made of each.
fn lost_keys(keys: &chasm_config::Keys) -> Vec<(&'static str, Lost)> {
    let mut out = Vec::new();
    for (direct, defaults, set) in [
        (false, chasm_config::DEFAULT_PREFIX, &keys.prefix),
        (true, chasm_config::DEFAULT_DIRECT, &keys.direct),
    ] {
        for (key, name) in defaults {
            let canon = canonical(key);
            let Some((_, binding)) = set.iter().find(|(k, _)| canonical(k) == canon) else {
                continue;
            };
            let now = match binding {
                KeyBinding::Command(now) if now == name => continue,
                KeyBinding::Command(now) => Some(now.clone()),
                KeyBinding::Popup { name, .. } => Some(format!("popup {name}")),
                KeyBinding::None => None,
            };
            let Some(line) = keys.line_of(direct, key) else {
                continue;
            };
            out.push((
                *name,
                Lost {
                    key: (*key).to_owned(),
                    direct,
                    line,
                    now,
                },
            ));
        }
    }
    out
}

impl Cmd {
    /// The command a config file names, if it is one.
    pub fn from_name(name: &str) -> Option<Cmd> {
        use Cmd::*;
        use Direction::*;
        let number = |prefix: &str| {
            name.strip_prefix(prefix)
                .and_then(|n| n.parse::<u8>().ok())
                .filter(|n| (1..=9).contains(n))
        };
        if let Some(n) = number("tab-") {
            return Some(Tab(n));
        }
        if let Some(n) = number("line-") {
            return Some(Line(n));
        }
        let split = |agent, axis| Split { agent, axis };
        Some(match name {
            "new-shell-tab" => NewShellTab,
            "new-shell-in" => NewShellIn,
            "new-agent-tab" => NewAgentTab,
            "new-agent-in" => NewAgentIn,
            "split-right" => split(false, Axis::LeftRight),
            "split-down" => split(false, Axis::TopBottom),
            "split-agent-right" => split(true, Axis::LeftRight),
            "split-agent-down" => split(true, Axis::TopBottom),
            "next-tab" => StepTab { forward: true },
            "prev-tab" => StepTab { forward: false },
            "last-tab" => LastTab,
            "choose-window" => ChooseWindow,
            "rename-tab" => RenameTab,
            "close-tab" => CloseTab,
            "close-pane" => ClosePane,
            "close-terminal" => CloseTerminal,
            "next-line" => StepLine { forward: true },
            "prev-line" => StepLine { forward: false },
            "focus-left" => Focus(Left),
            "focus-down" => Focus(Down),
            "focus-up" => Focus(Up),
            "focus-right" => Focus(Right),
            "next-pane" => Cycle { forward: true },
            "prev-pane" => Cycle { forward: false },
            "toggle-zoom" => ToggleZoom,
            "swap-prev" => SwapCycle { forward: false },
            "swap-next" => SwapCycle { forward: true },
            "swap-left" => Swap(Left),
            "swap-down" => Swap(Down),
            "swap-up" => Swap(Up),
            "swap-right" => Swap(Right),
            "rotate-panes" => RotatePanes,
            "resize-left" => Resize(Left),
            "resize-down" => Resize(Down),
            "resize-up" => Resize(Up),
            "resize-right" => Resize(Right),
            "toggle-popup" => TogglePopup,
            "send-prefix" => SendPrefix,
            "next-attention" => NextAttention,
            "search" => Search,
            "open-in-editor" => OpenInEditor,
            "remove-worktree" => RemoveWorktree,
            "clean-up-worktrees" => CleanUpWorktrees,
            "rebase-worktree" => RebaseWorktree,
            "copy-branch-name" => CopyBranchName,
            "rename-session" => RenameSession,
            "copy-debug-info" => CopyDebugInfo,
            "toggle-focus" => ToggleFocus,
            "toggle-changes" => ToggleChanges,
            "show-processes" => ShowProcesses,
            "open-port" => OpenPort,
            "stop-process" => StopProcess,
            "maximise-changes" => MaximiseChanges,
            "new-worktree" => NewWorktree,
            "open-config" => OpenConfig,
            "command-palette" => CommandPalette,
            "switch-profile" => SwitchProfile,
            _ => return None,
        })
    }
}

/// Binds `key`, as the config spells it, to `action` in `context`; a key
/// or context gpui can't read binds nothing.
fn bind<A: Action>(cx: &mut App, key: &str, action: A, context: &str) {
    let Ok(predicate) = KeyBindingContextPredicate::parse(context) else {
        return;
    };
    let binding = GpuiBinding::load(
        key,
        Box::new(action),
        Some(Rc::new(predicate)),
        false,
        None,
        cx,
    );
    if let Ok(binding) = binding {
        cx.bind_keys([binding]);
    }
}

/// The keys [`apply`] has bound in gpui.
struct Applied {
    prefix_key: String,
    direct: Vec<(String, Reach)>,
}

impl Global for Applied {}

/// Binds `keymap`'s prefix key and direct keys in gpui over the previous
/// ones, which it unbinds where the new keymap doesn't bind them. A key a
/// terminal or the composer uses itself stays hidden from it, once a
/// binding hid it, until the app restarts.
pub fn apply(keymap: &Keymap, cx: &mut App) {
    // ⌘ and ⌃ shortcuts and the prefix don't run while the prefix is armed,
    // its next key being its own, or while the chooser is open.
    let guarded = format!(
        "Shell && !{} && !{} && !{}",
        crate::prefix::KEY_CONTEXT,
        crate::chooser::KEY_CONTEXT,
        crate::switcher::KEY_CONTEXT
    );
    let anywhere = format!(
        "Shell && !{} && !{}",
        crate::prefix::KEY_CONTEXT,
        crate::switcher::KEY_CONTEXT
    );
    let history_field = format!("{} > Editor", crate::history::KEY_CONTEXT);
    let not_terminal = format!("{guarded} && !{}", chasm_terminal_view::KEY_CONTEXT);
    let contexts = |reach: Reach| -> Vec<String> {
        match reach {
            Reach::Everywhere => vec![
                guarded.clone(),
                "Composer > Editor".to_owned(),
                history_field.clone(),
            ],
            Reach::NotTerminal => vec![
                not_terminal.clone(),
                "Composer && !Completion > Editor".to_owned(),
            ],
        }
    };
    let (old_prefix, old_direct) = match cx.try_global::<Applied>() {
        Some(applied) => (Some(applied.prefix_key.clone()), applied.direct.clone()),
        None => (None, Vec::new()),
    };

    let direct: Vec<(String, Cmd, Reach)> = keymap
        .direct
        .iter()
        .map(|(key, cmd, _)| {
            let reach = match parse_key(key) {
                Ok(k) if k.alt && !k.cmd => Reach::NotTerminal,
                _ => Reach::Everywhere,
            };
            (key.clone(), *cmd, reach)
        })
        .collect();
    let kept: HashSet<String> = direct.iter().map(|(k, _, _)| canonical(k)).collect();
    for (key, reach) in old_direct {
        if !kept.contains(&canonical(&key)) {
            for ctx in contexts(reach) {
                bind(cx, &key, NoAction, &ctx);
            }
        }
    }
    for (key, cmd, reach) in &direct {
        for ctx in contexts(*reach) {
            bind(cx, key, Run(*cmd), &ctx);
        }
    }

    // The prefix key. ⌃F in an editor moves forward a character, which it
    // gives back when the prefix moves elsewhere.
    let editors = ["Composer > Editor".to_owned(), history_field];
    let key = keymap.prefix_key.as_str();
    if let Some(old) = old_prefix.filter(|old| canonical(old) != canonical(key)) {
        bind(cx, &old, NoAction, &anywhere);
        for ctx in &editors {
            if canonical(&old) == "ctrl-f" {
                bind(cx, &old, chasm_editor::Right, ctx);
            } else {
                bind(cx, &old, NoAction, ctx);
            }
        }
    }
    bind(cx, key, ArmPrefix, &anywhere);
    for ctx in &editors {
        bind(cx, key, ArmPrefix, ctx);
    }
    cx.set_global(Applied {
        prefix_key: keymap.prefix_key.clone(),
        direct: direct.into_iter().map(|(k, _, r)| (k, r)).collect(),
    });
}

/// How a prefix key is named in the bar: `⌃F`.
pub fn prefix_label(keymap: &Keymap) -> SharedString {
    display_key(&keymap.prefix_key).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &'static str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[test]
    fn every_config_command_name_is_a_command() {
        for name in chasm_config::COMMAND_NAMES {
            assert!(Cmd::from_name(name).is_some(), "{name}");
        }
        assert_eq!(Cmd::from_name("tab-0"), None);
        assert_eq!(Cmd::from_name("line-10"), None);
    }

    #[test]
    fn the_file_rebinds_the_prefix_keys() {
        let mut config = Interaction::default();
        config.keys.prefix.insert(
            "ctrl-f".into(),
            KeyBinding::Popup {
                name: "files".into(),
                args: "--zoxide".into(),
            },
        );
        config.keys.prefix.insert("x".into(), KeyBinding::None);
        config
            .keys
            .prefix
            .insert("f".into(), KeyBinding::Command("toggle-zoom".into()));
        config
            .keys
            .prefix
            .insert("a".into(), KeyBinding::Command("new-agent-in".into()));
        let keymap = Keymap::new(&config);
        let popup = keymap.command(&ks("ctrl-f")).unwrap();
        assert_eq!(
            keymap.call(popup),
            Some(&Call {
                name: "files".into(),
                args: "--zoxide".into()
            })
        );
        assert_eq!(keymap.command(&ks("x")), None);
        assert_eq!(keymap.command(&ks("f")), Some(Cmd::ToggleZoom));
        assert_eq!(keymap.command(&ks("a")), Some(Cmd::NewAgentIn));
        // The rest is as built in.
        assert_eq!(keymap.command(&ks("c")), Some(Cmd::NewShellTab));
    }

    #[test]
    fn f_is_kept_until_bound() {
        assert!(matches!(
            Keymap::default().command(&ks("f")),
            Some(Cmd::Reserved(_))
        ));
        let mut config = Interaction::default();
        config.keys.prefix.insert("f".into(), KeyBinding::None);
        assert_eq!(Keymap::new(&config).command(&ks("f")), None);
    }
}
