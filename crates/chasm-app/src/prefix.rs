//! The ⌃F prefix, like tmux's: ⌃F arms it and the next key runs one
//! command from [`COMMANDS`] and is never typed.
//!
//! While armed, focus is on the prefix's own element, which takes no text
//! input, so the next key reaches neither the focused terminal nor an
//! input method. A command runs as an action dispatched from the focus the
//! prefix was armed from, as if bound there. Escape, an unknown key, a
//! click, a focus change or the window going inactive disarm it.

use gpui::{
    Action, App, Div, FocusHandle, FontWeight, KeyBinding, KeybindingKeystroke, Keystroke,
    Modifiers, NoAction, SharedString, actions, div, prelude::*, px,
};

use crate::style;

actions!(
    prefix,
    [
        /// Arms the prefix.
        ArmPrefix,
        /// Shows the selected worktree's popup shell, or hides it.
        TogglePopup,
        /// Sends a literal ⌃F where the prefix was armed.
        SendPrefix,
    ]
);

/// The key context of the armed prefix's element.
pub const KEY_CONTEXT: &str = "Prefix";

/// A key the armed prefix takes, and what it runs.
pub struct Command {
    /// As [`Keystroke::parse`] reads it.
    pub key: &'static str,
    /// The key as the bar shows it.
    pub label: &'static str,
    pub description: &'static str,
    /// Shown at the bar's end, by the cancel key.
    pub trailing: bool,
    pub action: fn() -> Box<dyn Action>,
}

pub const COMMANDS: &[Command] = &[
    Command {
        key: "p",
        label: "p",
        description: "popup",
        trailing: false,
        action: || Box::new(TogglePopup),
    },
    Command {
        key: "a",
        label: "a",
        description: "send ⌃F",
        trailing: true,
        action: || Box::new(SendPrefix),
    },
];

/// The command `keystroke` runs, if any, matched as a binding is, so a
/// shifted symbol matches by the character it types.
pub fn command(keystroke: &Keystroke) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| {
        Keystroke::parse(c.key)
            .is_ok_and(|k| keystroke.should_match(&KeybindingKeystroke::from_keystroke(k)))
    })
}

/// Binds ⌃F to arm the prefix from anywhere in `shell_context` that isn't
/// the armed prefix, and from the composer over the editor's own ⌃F.
/// Registered after the editor's bindings, so it wins in the composer.
/// `global` are the keys bound outside every context: the armed prefix
/// unbinds them, so they reach it as unknown keys and only disarm it.
pub fn bind_keys(shell_context: &str, global: &[&'static str], cx: &mut App) {
    let anywhere = format!("{shell_context} && !{KEY_CONTEXT}");
    cx.bind_keys([
        KeyBinding::new("ctrl-f", ArmPrefix, Some(anywhere.as_str())),
        KeyBinding::new("ctrl-f", ArmPrefix, Some("Composer > Editor")),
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
/// the prefix's focus is elsewhere, on an element of no size.
pub fn bar() -> Div {
    let entry = |label: &'static str, description: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(kbd(label))
            .child(description)
    };
    let (trailing, leading): (Vec<_>, Vec<_>) = COMMANDS.iter().partition(|c| c.trailing);
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(26.))
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(13.))
        .border_t_1()
        .border_color(style::border())
        .bg(style::panel2())
        .text_color(style::muted())
        .text_size(px(11.))
        .whitespace_nowrap()
        .overflow_hidden()
        .child(
            div()
                .mr(px(4.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style::accent())
                .child("⌃F"),
        )
        .children(leading.iter().map(|c| entry(c.label, c.description)))
        .child(div().flex_1())
        .children(trailing.iter().map(|c| entry(c.label, c.description)))
        .child(entry("esc", "cancel"))
}

fn kbd(label: &'static str) -> Div {
    div()
        .min_w(px(16.))
        .h(px(16.))
        .px(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(style::alpha(gpui::rgb(0xffffff), 0.07))
        .text_color(style::text2())
        .font_family(style::MONO)
        .child(SharedString::from(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &'static str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[test]
    fn a_command_is_its_key_alone() {
        assert_eq!(command(&ks("p")).unwrap().description, "popup");
        assert_eq!(command(&ks("a")).unwrap().description, "send ⌃F");
        assert!(command(&ks("ctrl-p")).is_none());
        assert!(command(&ks("shift-p")).is_none());
        assert!(command(&ks("escape")).is_none());
        assert!(command(&ks("x")).is_none());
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
    fn every_command_parses() {
        for c in COMMANDS {
            assert!(Keystroke::parse(c.key).is_ok(), "{}", c.key);
        }
    }
}
