//! The ⌃F prefix, like tmux's: ⌃F arms it and the next key runs one
//! command from [`COMMANDS`] and is never typed.
//!
//! While armed, focus is on the prefix's own element, which takes no text
//! input, so the next key reaches neither the focused terminal nor an
//! input method. A command runs as an action dispatched from the focus the
//! prefix was armed from, as if bound there. Escape, an unknown key, a
//! click, a focus change or the window going inactive disarm it.

use chasm_protocol::layout::{Axis, Direction};
use gpui::{
    App, Div, FocusHandle, FontWeight, KeyBinding, Modifiers, NoAction, SharedString, actions, div,
    prelude::*,
};

use crate::keymap::Keymap;
use crate::style;
use crate::style::Typed as _;

actions!(
    prefix,
    [
        /// Arms the prefix.
        ArmPrefix,
    ]
);

/// A window command: what a prefix key or a direct shortcut asks for.
/// What it acts on is resolved when it runs: the selected worktree, its
/// active tab and that tab's selected pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    /// A new shell tab in this worktree.
    NewShellTab,
    /// A new shell tab in a worktree picked from a list.
    NewShellIn,
    /// A new agent tab in this worktree.
    NewAgentTab,
    /// A new agent tab in a worktree picked from a list.
    NewAgentIn,
    /// A new shell, or agent, beside the selected pane: right of it or
    /// below it.
    Split {
        agent: bool,
        axis: Axis,
    },
    /// The next or previous tab, wrapping.
    StepTab {
        forward: bool,
    },
    /// The tab with this number, from 1, if there is one.
    Tab(u8),
    /// The tab selected before this one.
    LastTab,
    /// Picks a tab or a worktree from every worktree's.
    ChooseWindow,
    RenameTab,
    CloseTab,
    /// Closes the selected pane, an agent's or a terminal's.
    ClosePane,
    /// Closes the selected pane if it shows a terminal.
    CloseTerminal,
    /// The next or previous sidebar line, as a click on it.
    StepLine {
        forward: bool,
    },
    /// The sidebar line with this number, from 1, as a click on it, if
    /// there is one.
    Line(u8),
    /// The pane next to the selected one that way; it doesn't wrap.
    Focus(Direction),
    /// The next or previous pane, wrapping.
    Cycle {
        forward: bool,
    },
    ToggleZoom,
    /// Swaps the selected pane's place with the next or previous pane's,
    /// wrapping; the selection goes with it.
    SwapCycle {
        forward: bool,
    },
    /// Swaps the selected pane's place with that of the pane next to it
    /// that way; the selection goes with it.
    Swap(Direction),
    /// Moves every pane of the tab one place on in cycle order.
    RotatePanes,
    /// Moves the nearest divider of that direction's axis that way.
    Resize(Direction),
    /// Shows the worktree's popup shell, or hides it.
    TogglePopup,
    /// Sends a literal ⌃F where the prefix was armed.
    SendPrefix,
    /// The next agent that needs the user, in the whole channel, wrapping.
    NextAttention,
    /// Searches every harness's past sessions, to continue one.
    Search,
    /// Opens the selected worktree in the user's editor.
    OpenInEditor,
    /// Asks to remove the selected worktree, as its menu's "Remove
    /// worktree…" does.
    RemoveWorktree,
    /// Edits the shown session's name in its pane's header, as its menu's
    /// "Rename" does.
    RenameSession,
    /// Lists only the current project in the sidebar, or every project
    /// again.
    ToggleFocus,
    /// Shows the changes panel beside the tabs, or hides it.
    ToggleChanges,
    /// Opens the Processes popover for every worktree, or closes it.
    ShowProcesses,
    /// Lists the ports Chasm's processes listen on, to open or copy one.
    OpenPort,
    /// Shows the changes panel over the tabs, or back beside them.
    MaximiseChanges,
    /// Asks for the name of a project's new worktree.
    NewWorktree,
    /// Opens the config file in the user's editor.
    OpenConfig,
    /// Lists every command with its keys, to run one.
    CommandPalette,
    /// Runs a configured popup: the call `n` of the keymap.
    Popup(u16),
    /// A key kept for a later feature: it only says so.
    Reserved(&'static str),
}

/// Runs a [`Cmd`]: what prefix keys and direct shortcuts dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = prefix, no_json)]
pub struct Run(pub Cmd);

/// The key context of the armed prefix's element.
pub const KEY_CONTEXT: &str = "Prefix";

/// What the bar lists: the commands whose keys it shows, what they do,
/// and whether it goes at the bar's end, by the cancel key. The keys come
/// from the keymap; `labels` are how the built-in keys are shown, grouped.
struct Hint {
    commands: &'static [&'static str],
    labels: &'static [&'static str],
    text: &'static str,
}

const fn hint_of(
    commands: &'static [&'static str],
    labels: &'static [&'static str],
    text: &'static str,
) -> Hint {
    Hint {
        commands,
        labels,
        text,
    }
}

const HINTS: &[Hint] = &[
    hint_of(&["split-right"], &["v"], "split right"),
    hint_of(&["split-down"], &["s"], "split down"),
    hint_of(&["new-shell-tab"], &["c"], "new window"),
    hint_of(&["new-agent-tab"], &["t"], "new agent"),
    hint_of(
        &["split-agent-right", "split-agent-down"],
        &["V", "S"],
        "agent split",
    ),
    hint_of(&["new-shell-in"], &["⌃O"], "window in…"),
    hint_of(
        &[
            "next-tab", "prev-tab", "tab-1", "tab-2", "tab-3", "tab-4", "tab-5", "tab-6", "tab-7",
            "tab-8", "tab-9", "last-tab",
        ],
        &["n", "N", "1–9", "⇥"],
        "windows",
    ),
    hint_of(&["choose-window"], &["w"], "choose"),
    hint_of(&["command-palette"], &[":"], "commands"),
    hint_of(&["next-attention"], &["Space"], "needs you"),
    hint_of(&["toggle-focus"], &["F"], "focus project"),
    hint_of(&["rename-tab"], &[","], "rename"),
    hint_of(&["close-tab"], &["&"], "close window"),
    hint_of(&["prev-line", "next-line"], &["(", ")"], "line"),
    hint_of(&["toggle-popup"], &["p"], "popup"),
    hint_of(&["open-in-editor"], &["e"], "editor"),
    hint_of(&["remove-worktree"], &["X"], "remove worktree"),
    hint_of(&["toggle-changes"], &["d"], "changes"),
    hint_of(&["maximise-changes"], &["D"], "maximise changes"),
    hint_of(
        &["focus-left", "focus-down", "focus-up", "focus-right"],
        &["h", "j", "k", "l"],
        "move",
    ),
    hint_of(
        &[
            "swap-prev",
            "swap-next",
            "swap-left",
            "swap-down",
            "swap-up",
            "swap-right",
        ],
        &["{", "}", "H", "J", "K", "L"],
        "swap",
    ),
    hint_of(&["toggle-zoom"], &["z"], "zoom"),
    hint_of(&["close-pane"], &["x"], "close"),
    hint_of(&["next-pane"], &["o"], "next"),
    hint_of(
        &["resize-left", "resize-right", "resize-down", "resize-up"],
        &["<", ">", "+", "-"],
        "resize",
    ),
];

/// A hint's keycaps and text as the keymap has it, if any key is left to
/// show: the built-in keys' own grouping while they are the built-in ones,
/// else the keys now bound, in order.
fn shown(hint: &Hint, keymap: &Keymap) -> Option<(Vec<SharedString>, SharedString)> {
    let cmds: Vec<Cmd> = hint
        .commands
        .iter()
        .filter_map(|name| Cmd::from_name(name))
        .collect();
    let bound: Vec<&str> = cmds.iter().flat_map(|cmd| keymap.keys_of(*cmd)).collect();
    let defaults: Vec<&str> = chasm_config::DEFAULT_PREFIX
        .iter()
        .filter(|(_, name)| hint.commands.contains(name))
        .map(|(key, _)| *key)
        .collect();
    let same = |a: &[&str], b: &[&str]| {
        let set = |keys: &[&str]| -> std::collections::BTreeSet<String> {
            keys.iter().map(|k| chasm_config::canonical(k)).collect()
        };
        set(a) == set(b)
    };
    let keys: Vec<SharedString> = if same(&bound, &defaults) {
        hint.labels.iter().map(|l| SharedString::from(*l)).collect()
    } else {
        let mut seen = Vec::new();
        for key in bound {
            let label = SharedString::from(crate::keymap::display_key(key));
            if !seen.contains(&label) {
                seen.push(label);
            }
        }
        seen
    };
    (!keys.is_empty()).then(|| (keys, hint.text.into()))
}

/// Binds the keys no binding may take from the armed prefix: `global` are
/// the keys bound outside every context, which the armed prefix unbinds so
/// they reach it as unknown keys and only disarm it. The prefix key and
/// the shortcuts are bound by [`crate::keymap::apply`].
pub fn bind_keys(global: &[&'static str], cx: &mut App) {
    cx.bind_keys(
        global
            .iter()
            .map(|key| KeyBinding::new(key, NoAction, Some(KEY_CONTEXT))),
    );
}

/// The prefix's state, kept by the window's shell.
pub struct Prefix {
    pub focus: FocusHandle,
    /// Armed, with what had focus before.
    armed: Option<Option<FocusHandle>>,
    /// A key the prefix took and that is still down: its repeats are
    /// swallowed too, wherever focus went.
    pub held: Option<Held>,
}

/// A key the prefix took, as gpui named it, and the modifiers held with
/// it.
pub struct Held {
    key: String,
    modifiers: Modifiers,
}

impl Held {
    /// `key`, pressed with `modifiers`, as the window has them.
    pub fn new(key: &str, modifiers: Modifiers) -> Self {
        Self {
            key: key.to_owned(),
            modifiers,
        }
    }

    /// Whether `key` is this key.
    pub fn is(&self, key: &str) -> bool {
        self.key == key
    }

    /// Whether the modifiers changing to `modifiers` ends the hold. gpui
    /// names a key by what it types, so a Shift or Option let go of first
    /// renames its release (`!` comes up as `1`), and a ⌘ chord's release
    /// never comes: the key is let go of, as far as can be told.
    pub fn ended_by(&self, modifiers: Modifiers) -> bool {
        let m = (modifiers.shift, modifiers.alt, modifiers.platform);
        let held = &self.modifiers;
        m != (held.shift, held.alt, held.platform)
    }
}

impl Prefix {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            armed: None,
            held: None,
        }
    }

    pub fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    pub fn arm(&mut self, origin: Option<FocusHandle>) {
        // The origin is never the prefix itself.
        let origin = origin.filter(|o| *o != self.focus);
        self.armed = Some(origin);
    }

    /// Gives focus back to `origin` instead when it disarms, as when the
    /// view it was armed from went away.
    pub fn retarget(&mut self, origin: Option<FocusHandle>) {
        if let Some(armed) = &mut self.armed {
            *armed = origin;
        }
    }

    /// Disarms it, giving back what had focus before, if it was armed.
    pub fn disarm(&mut self) -> Option<Option<FocusHandle>> {
        self.armed.take()
    }
}

/// The bar over the window's bottom while the prefix is armed, listing
/// what the next key does, as tmux's status line does. It takes no focus:
/// the prefix's focus is elsewhere, on an element of no size. Where one
/// row can't hold every key, it grows upward in rows, so none is hidden.
pub fn bar(keymap: &Keymap) -> Div {
    let entry = |keys: Vec<SharedString>, description: SharedString| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(5.))
            .child(
                div()
                    .flex()
                    .gap(style::r(2.))
                    .children(keys.into_iter().map(kbd)),
            )
            .child(description)
    };
    let marker = div()
        .flex_none()
        .h(KBD_HEIGHT)
        .flex()
        .items_center()
        .mr(style::r(4.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::accent())
        .child(crate::keymap::prefix_label(keymap));
    let leading = HINTS.iter().filter_map(|h| shown(h, keymap));
    // The keys the file bound to popups.
    let popups = keymap.prefix_keys().filter_map(|(key, cmd)| {
        let call = keymap.call(cmd)?;
        Some((
            vec![SharedString::from(crate::keymap::display_key(key))],
            SharedString::from(call.name.clone()),
        ))
    });
    let send = keymap.keys_of(Cmd::SendPrefix).next().map(|key| {
        (
            vec![SharedString::from(crate::keymap::display_key(key))],
            SharedString::from(format!("send {}", crate::keymap::prefix_label(keymap))),
        )
    });
    // The keys that leave the prefix go last, at the right of their row.
    let exits = div()
        .flex_none()
        .ml_auto()
        .flex()
        .items_center()
        .gap(style::r(14.))
        .children(send.map(|(keys, text)| entry(keys, text)))
        .child(entry(vec!["esc".into()], "cancel".into()));
    strip()
        .flex_wrap()
        .gap_y(style::r(5.))
        .child(marker)
        .children(leading.map(|(keys, text)| entry(keys, text)))
        .children(popups.map(|(keys, text)| entry(keys, text)))
        .child(exits)
}

/// A brief word in the bar's place, as for a key kept for later.
pub fn hint(text: SharedString) -> Div {
    strip().child(div().text_color(style::text2()).child(text))
}

fn strip() -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .min_h(style::r(26.))
        .flex()
        .items_center()
        .gap(style::r(14.))
        .px(style::r(13.))
        .py(style::r(5.))
        .border_t_1()
        .border_color(style::border())
        .bg(style::panel2())
        .text_color(style::muted())
        .ty(style::ty::CAPTION)
        .whitespace_nowrap()
        .overflow_hidden()
}

/// A key cap's height, which sets a row's: a strip of one row is as tall
/// as the status bar it covers.
const KBD_HEIGHT: gpui::Rems = style::r(16.);

fn kbd(label: SharedString) -> Div {
    div()
        .min_w(style::r(16.))
        .h(KBD_HEIGHT)
        .px(style::r(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .bg(style::wash())
        .text_color(style::text2())
        .ty(style::ty::MICRO.mono())
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Keystroke;

    fn ks(s: &'static str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    /// A key as macOS reports it: shifted symbols lose their shift, a
    /// shifted letter keeps it, a Ctrl chord types nothing.
    fn typed(key: &str, modifiers: Modifiers, key_char: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    const fn split(agent: bool, axis: Axis) -> Cmd {
        Cmd::Split { agent, axis }
    }

    #[test]
    fn a_held_key_ends_when_its_modifiers_change() {
        let shift = Modifiers::shift();
        let none = Modifiers::default();
        // Shift+1 arrives as `!`; with Shift let go of first, `1` comes up.
        assert!(Held::new("!", shift).ended_by(none));
        // ⌘K's release never comes; letting go of ⌘ ends it.
        assert!(Held::new("k", Modifiers::command()).ended_by(none));
        assert!(Held::new("π", Modifiers::alt()).ended_by(none));
        // Control is no part of a key's name.
        assert!(!Held::new("p", none).ended_by(Modifiers::control()));
        assert!(!Held::new("!", shift).ended_by(shift));
    }

    #[test]
    fn keys_run_their_commands() {
        use Cmd::*;
        use Direction::*;
        let keymap = Keymap::default();
        let none = Modifiers::none();
        let shift = Modifiers::shift();
        let ctrl = Modifiers::control();
        let cases = [
            (typed("c", none, Some("c")), NewShellTab),
            (typed("c", shift, Some("C")), NewShellIn),
            (typed("o", ctrl, None), NewShellIn),
            (typed("t", none, Some("t")), NewAgentTab),
            (typed("x", shift, Some("X")), RemoveWorktree),
            (typed("v", none, Some("v")), split(false, Axis::LeftRight)),
            (typed("%", none, Some("%")), split(false, Axis::LeftRight)),
            (typed("s", none, Some("s")), split(false, Axis::TopBottom)),
            (typed("\"", none, Some("\"")), split(false, Axis::TopBottom)),
            (typed("v", shift, Some("V")), split(true, Axis::LeftRight)),
            (typed("s", shift, Some("S")), split(true, Axis::TopBottom)),
            (typed("n", none, Some("n")), StepTab { forward: true }),
            (typed("n", shift, Some("N")), StepTab { forward: false }),
            (typed("1", none, Some("1")), Tab(1)),
            (typed("9", none, Some("9")), Tab(9)),
            (typed("tab", none, Some("\t")), LastTab),
            (typed("w", none, Some("w")), ChooseWindow),
            (typed(",", none, Some(",")), RenameTab),
            (typed("&", none, Some("&")), CloseTab),
            (typed("x", none, Some("x")), ClosePane),
            (typed("(", none, Some("(")), StepLine { forward: false }),
            (typed(")", none, Some(")")), StepLine { forward: true }),
            (typed("h", none, Some("h")), Focus(Left)),
            (typed("j", none, Some("j")), Focus(Down)),
            (typed("k", none, Some("k")), Focus(Up)),
            (typed("l", none, Some("l")), Focus(Right)),
            (typed("left", none, None), Focus(Left)),
            (typed("down", none, None), Focus(Down)),
            (typed("up", none, None), Focus(Up)),
            (typed("right", none, None), Focus(Right)),
            (typed("o", none, Some("o")), Cycle { forward: true }),
            (typed("z", none, Some("z")), ToggleZoom),
            (typed("{", none, Some("{")), SwapCycle { forward: false }),
            (typed("}", none, Some("}")), SwapCycle { forward: true }),
            (typed("h", shift, Some("H")), Swap(Left)),
            (typed("j", shift, Some("J")), Swap(Down)),
            (typed("k", shift, Some("K")), Swap(Up)),
            (typed("l", shift, Some("L")), Swap(Right)),
            (typed("<", none, Some("<")), Resize(Left)),
            (typed(">", none, Some(">")), Resize(Right)),
            (typed("-", none, Some("-")), Resize(Up)),
            (typed("+", none, Some("+")), Resize(Down)),
            (typed("p", none, Some("p")), TogglePopup),
            (typed("a", none, Some("a")), SendPrefix),
            (typed("space", none, Some(" ")), NextAttention),
            (typed("f", shift, Some("F")), ToggleFocus),
            (typed("d", none, Some("d")), ToggleChanges),
            (typed("d", shift, Some("D")), MaximiseChanges),
            (typed(":", none, Some(":")), CommandPalette),
            // A symbol typed with a modifier on another layout matches
            // by what it types.
            (typed("5", shift, Some("%")), split(false, Axis::LeftRight)),
            (typed("]", shift, Some("}")), SwapCycle { forward: true }),
        ];
        for (key, cmd) in cases {
            assert_eq!(keymap.command(&key), Some(cmd), "{key:?}");
        }
        assert!(matches!(keymap.command(&ks("f")), Some(Reserved(_))));
    }

    #[test]
    fn other_keys_run_nothing() {
        for key in [
            "ctrl-p",
            "shift-p",
            "escape",
            "q",
            "0",
            "shift-tab",
            "ctrl-shift-o",
            "cmd-c",
            "ctrl-c",
            "alt-h",
            "enter",
        ] {
            assert_eq!(Keymap::default().command(&ks(key)), None, "{key}");
        }
    }
}
