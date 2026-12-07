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
    App, Div, FocusHandle, FontWeight, KeyBinding, KeybindingKeystroke, Keystroke, Modifiers,
    NoAction, SharedString, actions, div, prelude::*,
};

use crate::style;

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
    /// Lists only the current project in the sidebar, or every project
    /// again.
    ToggleFocus,
    /// Shows the changes panel beside the tabs, or hides it.
    ToggleChanges,
    /// A key kept for a later feature: it only says so.
    Reserved(&'static str),
}

/// Runs a [`Cmd`]: what prefix keys and direct shortcuts dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = prefix, no_json)]
pub struct Run(pub Cmd);

/// The key context of the armed prefix's element.
pub const KEY_CONTEXT: &str = "Prefix";

/// The keys the armed prefix takes, as [`Keystroke::parse`] reads them,
/// and what each runs. A shifted symbol is written as the symbol, so it
/// matches whatever keys type it.
pub const COMMANDS: &[(&str, Cmd)] = {
    use Cmd::*;
    use Direction::*;
    &[
        ("c", NewShellTab),
        ("ctrl-o", NewShellIn),
        ("shift-c", NewShellIn),
        ("t", NewAgentTab),
        (
            "v",
            Split {
                agent: false,
                axis: Axis::LeftRight,
            },
        ),
        (
            "%",
            Split {
                agent: false,
                axis: Axis::LeftRight,
            },
        ),
        (
            "s",
            Split {
                agent: false,
                axis: Axis::TopBottom,
            },
        ),
        (
            "\"",
            Split {
                agent: false,
                axis: Axis::TopBottom,
            },
        ),
        (
            "shift-v",
            Split {
                agent: true,
                axis: Axis::LeftRight,
            },
        ),
        (
            "shift-s",
            Split {
                agent: true,
                axis: Axis::TopBottom,
            },
        ),
        ("n", StepTab { forward: true }),
        ("shift-n", StepTab { forward: false }),
        ("1", Tab(1)),
        ("2", Tab(2)),
        ("3", Tab(3)),
        ("4", Tab(4)),
        ("5", Tab(5)),
        ("6", Tab(6)),
        ("7", Tab(7)),
        ("8", Tab(8)),
        ("9", Tab(9)),
        ("tab", LastTab),
        ("w", ChooseWindow),
        (",", RenameTab),
        ("&", CloseTab),
        ("x", ClosePane),
        ("(", StepLine { forward: false }),
        (")", StepLine { forward: true }),
        ("h", Focus(Left)),
        ("j", Focus(Down)),
        ("k", Focus(Up)),
        ("l", Focus(Right)),
        ("left", Focus(Left)),
        ("down", Focus(Down)),
        ("up", Focus(Up)),
        ("right", Focus(Right)),
        ("o", Cycle { forward: true }),
        ("z", ToggleZoom),
        ("<", Resize(Left)),
        (">", Resize(Right)),
        ("-", Resize(Up)),
        ("+", Resize(Down)),
        ("p", TogglePopup),
        ("a", SendPrefix),
        ("space", NextAttention),
        ("shift-f", ToggleFocus),
        ("e", OpenInEditor),
        ("d", ToggleChanges),
        ("f", Reserved("⌃F f is kept for the file picker.")),
    ]
};

/// The direct shortcuts: they run their command without the prefix, from
/// a terminal too, as each has ⌘, which a terminal never takes.
pub const SHORTCUTS: &[(&str, Cmd)] = {
    use Cmd::*;
    use Direction::*;
    &[
        (
            "cmd-d",
            Split {
                agent: false,
                axis: Axis::LeftRight,
            },
        ),
        (
            "shift-cmd-d",
            Split {
                agent: false,
                axis: Axis::TopBottom,
            },
        ),
        ("ctrl-cmd-h", Focus(Left)),
        ("ctrl-cmd-j", Focus(Down)),
        ("ctrl-cmd-k", Focus(Up)),
        ("ctrl-cmd-l", Focus(Right)),
        ("ctrl-cmd-left", Focus(Left)),
        ("ctrl-cmd-down", Focus(Down)),
        ("ctrl-cmd-up", Focus(Up)),
        ("ctrl-cmd-right", Focus(Right)),
        ("alt-cmd-left", Focus(Left)),
        ("alt-cmd-down", Focus(Down)),
        ("alt-cmd-up", Focus(Up)),
        ("alt-cmd-right", Focus(Right)),
        ("cmd-]", Cycle { forward: true }),
        ("cmd-[", Cycle { forward: false }),
        ("ctrl-cmd-z", ToggleZoom),
        ("shift-cmd-enter", ToggleZoom),
        ("shift-ctrl-cmd-h", Resize(Left)),
        ("shift-ctrl-cmd-j", Resize(Down)),
        ("shift-ctrl-cmd-k", Resize(Up)),
        ("shift-ctrl-cmd-l", Resize(Right)),
        ("shift-ctrl-cmd-left", Resize(Left)),
        ("shift-ctrl-cmd-down", Resize(Down)),
        ("shift-ctrl-cmd-up", Resize(Up)),
        ("shift-ctrl-cmd-right", Resize(Right)),
        ("cmd-w", CloseTerminal),
        ("cmd-k", Search),
        ("cmd-o", OpenInEditor),
        ("cmd-1", Line(1)),
        ("cmd-2", Line(2)),
        ("cmd-3", Line(3)),
        ("cmd-4", Line(4)),
        ("cmd-5", Line(5)),
        ("cmd-6", Line(6)),
        ("cmd-7", Line(7)),
        ("cmd-8", Line(8)),
        ("cmd-9", Line(9)),
    ]
};

/// Direct shortcuts with ⌥, which a terminal's program owns: they run
/// from everywhere else.
pub const ALT_SHORTCUTS: &[(&str, Cmd)] = {
    use Cmd::*;
    &[
        ("alt-1", Line(1)),
        ("alt-2", Line(2)),
        ("alt-3", Line(3)),
        ("alt-4", Line(4)),
        ("alt-5", Line(5)),
        ("alt-6", Line(6)),
        ("alt-7", Line(7)),
        ("alt-8", Line(8)),
        ("alt-9", Line(9)),
    ]
};

/// What the bar lists: keys, what they do, and whether it goes at the
/// bar's end, by the cancel key.
const HINTS: &[(&[&str], &str, bool)] = &[
    (&["v"], "split right", false),
    (&["s"], "split down", false),
    (&["c"], "new window", false),
    (&["t"], "new agent", false),
    (&["V", "S"], "agent split", false),
    (&["⌃O"], "window in…", false),
    (&["n", "N", "1–9", "⇥"], "windows", false),
    (&["w"], "choose", false),
    (&["Space"], "needs you", false),
    (&["F"], "focus project", false),
    (&[","], "rename", false),
    (&["&"], "close window", false),
    (&["(", ")"], "line", false),
    (&["p"], "popup", false),
    (&["e"], "editor", false),
    (&["d"], "changes", false),
    (&["h", "j", "k", "l"], "move", false),
    (&["z"], "zoom", false),
    (&["x"], "close", false),
    (&["o"], "next", false),
    (&["<", ">", "+", "-"], "resize", false),
    (&["a"], "send ⌃F", true),
];

/// The command `keystroke` runs, if any, matched as a binding is, so a
/// shifted symbol matches by the character it types.
pub fn command(keystroke: &Keystroke) -> Option<Cmd> {
    COMMANDS.iter().find_map(|(key, cmd)| {
        let key = Keystroke::parse(key).ok()?;
        keystroke
            .should_match(&KeybindingKeystroke::from_keystroke(key))
            .then_some(*cmd)
    })
}

/// Binds ⌃F to arm the prefix from anywhere in `shell_context` that isn't
/// the armed prefix, and from the composer's and History's search fields
/// over the editor's own ⌃F.
/// Registered after the editor's bindings, so it wins in those fields.
/// `global` are the keys bound outside every context: the armed prefix
/// unbinds them, so they reach it as unknown keys and only disarm it.
pub fn bind_keys(shell_context: &str, global: &[&'static str], cx: &mut App) {
    let anywhere = format!("{shell_context} && !{KEY_CONTEXT}");
    cx.bind_keys([
        KeyBinding::new("ctrl-f", ArmPrefix, Some(anywhere.as_str())),
        KeyBinding::new("ctrl-f", ArmPrefix, Some("Composer > Editor")),
        KeyBinding::new("ctrl-f", ArmPrefix, Some("History > Editor")),
    ]);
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
pub fn bar() -> Div {
    let entry = |keys: &'static [&'static str], description: &'static str| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(5.))
            .child(
                div()
                    .flex()
                    .gap(style::r(2.))
                    .children(keys.iter().map(|k| kbd(k))),
            )
            .child(description)
    };
    let (trailing, leading): (Vec<&Hint>, Vec<&Hint>) = HINTS.iter().partition(|h| h.2);
    let marker = div()
        .flex_none()
        .h(KBD_HEIGHT)
        .flex()
        .items_center()
        .mr(style::r(4.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::accent())
        .child("⌃F");
    // The keys that leave the prefix go last, at the right of their row.
    let exits = div()
        .flex_none()
        .ml_auto()
        .flex()
        .items_center()
        .gap(style::r(14.))
        .children(trailing.iter().map(|h| entry(h.0, h.1)))
        .child(entry(&["esc"], "cancel"));
    strip()
        .flex_wrap()
        .gap_y(style::r(5.))
        .child(marker)
        .children(leading.iter().map(|h| entry(h.0, h.1)))
        .child(exits)
}

type Hint = (&'static [&'static str], &'static str, bool);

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
        .text_size(style::size::S11)
        .whitespace_nowrap()
        .overflow_hidden()
}

/// A key cap's height, which sets a row's: a strip of one row is as tall
/// as the status bar it covers.
const KBD_HEIGHT: gpui::Rems = style::r(16.);

fn kbd(label: &'static str) -> Div {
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
        .font_family(style::mono())
        .text_size(style::size::S10_5)
        .child(SharedString::from(label))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let none = Modifiers::none();
        let shift = Modifiers::shift();
        let ctrl = Modifiers::control();
        let cases = [
            (typed("c", none, Some("c")), NewShellTab),
            (typed("c", shift, Some("C")), NewShellIn),
            (typed("o", ctrl, None), NewShellIn),
            (typed("t", none, Some("t")), NewAgentTab),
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
            (typed("<", none, Some("<")), Resize(Left)),
            (typed(">", none, Some(">")), Resize(Right)),
            (typed("-", none, Some("-")), Resize(Up)),
            (typed("+", none, Some("+")), Resize(Down)),
            (typed("p", none, Some("p")), TogglePopup),
            (typed("a", none, Some("a")), SendPrefix),
            (typed("space", none, Some(" ")), NextAttention),
            (typed("f", shift, Some("F")), ToggleFocus),
            (typed("d", none, Some("d")), ToggleChanges),
            // A symbol typed with a modifier on another layout matches
            // by what it types.
            (typed("5", shift, Some("%")), split(false, Axis::LeftRight)),
        ];
        for (key, cmd) in cases {
            assert_eq!(command(&key), Some(cmd), "{key:?}");
        }
        assert!(matches!(command(&ks("f")), Some(Reserved(_))));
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
            assert_eq!(command(&ks(key)), None, "{key}");
        }
    }

    #[test]
    fn every_key_parses_once() {
        let mut seen = std::collections::HashSet::new();
        for (key, _) in COMMANDS.iter().chain(SHORTCUTS) {
            let parsed = Keystroke::parse(key).unwrap_or_else(|_| panic!("{key}"));
            assert!(
                seen.insert(format!("{:?} {}", parsed.modifiers, parsed.key)),
                "{key} twice"
            );
        }
    }

    #[test]
    fn shortcuts_all_have_cmd() {
        // A terminal never takes a ⌘ chord, so none reaches its program.
        for (key, _) in SHORTCUTS {
            assert!(ks(key).modifiers.platform, "{key}");
        }
    }
}
