//! The keys a device gets as keys.
//!
//! Text goes to the device as text, made by the Mac's layout, input method
//! and dead keys. What isn't text is a key of the device's own keyboard: the
//! named keys, and letters held with ⌘ or ⌃, which are the device's
//! shortcuts.

use std::collections::BTreeMap;

use chasm_device_protocol::{InputEvent, Press};
use gpui::{Keystroke, Modifiers};

const CONTROL: u16 = 0xe0;
const SHIFT: u16 = 0xe1;
const ALT: u16 = 0xe2;
const COMMAND: u16 = 0xe3;

/// The keyboard page's usage of the key `name`, on a US keyboard for the
/// ones that type.
fn usage(name: &str) -> Option<u16> {
    let named = match name {
        "enter" => 0x28,
        "escape" => 0x29,
        "backspace" => 0x2a,
        "tab" => 0x2b,
        "space" => 0x2c,
        "home" => 0x4a,
        "pageup" => 0x4b,
        "delete" => 0x4c,
        "end" => 0x4d,
        "pagedown" => 0x4e,
        "right" => 0x4f,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=12).contains(&n).then(|| 0x39 + n);
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    Some(match c.to_ascii_lowercase() {
        c @ 'a'..='z' => 0x04 + (c as u16 - 'a' as u16),
        c @ '1'..='9' => 0x1e + (c as u16 - '1' as u16),
        '0' => 0x27,
        '-' | '_' => 0x2d,
        '=' | '+' => 0x2e,
        '[' | '{' => 0x2f,
        ']' | '}' => 0x30,
        '\\' | '|' => 0x31,
        ';' | ':' => 0x33,
        '\'' | '"' => 0x34,
        '`' | '~' => 0x35,
        ',' | '<' => 0x36,
        '.' | '>' => 0x37,
        '/' | '?' => 0x38,
        _ => return None,
    })
}

/// Whether `key` types nothing by itself.
fn is_named(key: &Keystroke) -> bool {
    key.key.chars().count() > 1 && key.key != "space"
}

fn modifiers(held: &Modifiers) -> Vec<u16> {
    [
        (held.control, CONTROL),
        (held.shift, SHIFT),
        (held.alt, ALT),
        (held.platform, COMMAND),
    ]
    .into_iter()
    .filter_map(|(held, usage)| held.then_some(usage))
    .collect()
}

/// The keys held on the device.
#[derive(Default)]
pub(super) struct Keys {
    /// By usage, with the modifiers it went down with.
    held: BTreeMap<u16, Vec<u16>>,
}

impl Keys {
    /// What the device gets for `key` going down, or `None` if it is for
    /// the text input to make something of.
    pub fn down(&mut self, key: &Keystroke, repeated: bool) -> Option<Vec<InputEvent>> {
        let chord = key.modifiers.platform || key.modifiers.control;
        if !chord && !is_named(key) {
            return None;
        }
        let Some(usage) = usage(&key.key) else {
            // A chord no keyboard of the device's has does nothing there.
            return chord.then(Vec::new);
        };
        let mods = modifiers(&key.modifiers);
        let mut out = Vec::new();
        // macOS doesn't tell of a key let go of while ⌘ is held, so a
        // chord is a press of its own.
        if chord {
            self.set(&mods, Press::Down, &mut out);
            out.push(press(usage, Press::Down));
            out.push(press(usage, Press::Up));
            self.set(&mods, Press::Up, &mut out);
            return Some(out);
        }
        // The device repeats a held key itself.
        if repeated || self.held.contains_key(&usage) {
            return Some(out);
        }
        self.set(&mods, Press::Down, &mut out);
        out.push(press(usage, Press::Down));
        self.held.insert(usage, mods);
        Some(out)
    }

    pub fn up(&mut self, key: &Keystroke) -> Vec<InputEvent> {
        let mut out = Vec::new();
        if let Some(usage) = usage(&key.key) {
            self.let_go(usage, &mut out);
        }
        out
    }

    /// Lets go of every key.
    pub fn release(&mut self) -> Vec<InputEvent> {
        let mut out = Vec::new();
        while let Some(&usage) = self.held.keys().next() {
            self.let_go(usage, &mut out);
        }
        out
    }

    /// Forgets the keys, on a device that holds none of them any more.
    pub fn forget(&mut self) {
        self.held.clear();
    }

    fn let_go(&mut self, usage: u16, out: &mut Vec<InputEvent>) {
        if let Some(mods) = self.held.remove(&usage) {
            out.push(press(usage, Press::Up));
            self.set(&mods, Press::Up, out);
        }
    }

    /// Presses or lets go of the modifiers no other key holds.
    fn set(&self, mods: &[u16], phase: Press, out: &mut Vec<InputEvent>) {
        let free = |m: &u16| !self.held.values().any(|held| held.contains(m));
        out.extend(mods.iter().filter(|m| free(m)).map(|&m| press(m, phase)));
    }
}

fn press(usage: u16, phase: Press) -> InputEvent {
    InputEvent::Key { usage, phase }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(keys: &'static str) -> Keystroke {
        Keystroke::parse(keys).unwrap()
    }

    fn sent(events: Vec<InputEvent>) -> Vec<(u16, bool)> {
        events
            .into_iter()
            .map(|e| match e {
                InputEvent::Key { usage, phase } => (usage, phase == Press::Down),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn what_types_is_left_to_the_text_input() {
        let mut keys = Keys::default();
        for typed in ["a", "shift-a", "alt-a", "ä", "space", "1", "alt-shift-/"] {
            assert_eq!(keys.down(&key(typed), false), None, "{typed}");
        }
    }

    #[test]
    fn named_keys_are_held_as_long_as_they_are() {
        let mut keys = Keys::default();
        let down = keys.down(&key("shift-left"), false).unwrap();
        assert_eq!(sent(down), [(SHIFT, true), (0x50, true)]);
        assert_eq!(keys.down(&key("shift-left"), true), Some(vec![]));
        // A second key with the same modifier doesn't press it again, nor
        // does the first let go of it.
        let down = keys.down(&key("shift-up"), false).unwrap();
        assert_eq!(sent(down), [(0x52, true)]);
        assert_eq!(sent(keys.up(&key("left"))), [(0x50, false)]);
        assert_eq!(sent(keys.release()), [(0x52, false), (SHIFT, false)]);
        assert_eq!(keys.release(), []);
    }

    #[test]
    fn chords_are_whole_presses() {
        let mut keys = Keys::default();
        let chord = keys.down(&key("cmd-shift-z"), false).unwrap();
        assert_eq!(
            sent(chord),
            [
                (SHIFT, true),
                (COMMAND, true),
                (0x1d, true),
                (0x1d, false),
                (SHIFT, false),
                (COMMAND, false),
            ]
        );
        assert_eq!(keys.release(), []);
        assert_eq!(keys.down(&key("cmd-ä"), false), Some(vec![]));
    }

    #[test]
    fn usages_are_those_of_the_keyboard_page() {
        for (name, expected) in [("a", 0x04), ("z", 0x1d), ("1", 0x1e), ("0", 0x27)] {
            assert_eq!(usage(name), Some(expected));
        }
        assert_eq!((usage("f1"), usage("f12")), (Some(0x3a), Some(0x45)));
        assert_eq!(
            (usage("f13"), usage("f"), usage("ß")),
            (None, Some(0x09), None)
        );
    }
}
