//! Keystrokes to the shim's key events.
//!
//! A key reaches the terminal one of two ways, and each keystroke takes
//! exactly one:
//!
//! - Keys the program reads as keys (Escape, Enter, Tab, Backspace,
//!   navigation, function keys, Ctrl chords, Option chords with Option as
//!   Meta) are sent from the key-down listener, which stops propagation so
//!   the platform's text input never sees them.
//! - Keys that type text are left to the platform's text input, so dead
//!   keys and input methods can compose them. The key-down listener only
//!   remembers the keystroke as [`Keyboard::pending`]; when the platform
//!   inserts that keystroke's own text in the same dispatch, the insertion
//!   is sent as the key with its text, so kitty key reporting still sees a
//!   key. Any other insertion (a composition, a dead key's result, Option
//!   composing, the character viewer) is an input method's commit.
//!
//! Releases are sent only for keys whose press was sent, so keys an input
//! method or an app binding took never release into the program.
//!
//! gpui names a key by what it types, without a physical key code, so
//! Shift pressed or released while a key is held renames the key's repeats
//! and release (`!` becomes `1`). A repeat or release under a name that
//! isn't down belongs to the one character key that is down and was
//! pressed with Shift the other way, when there is just one.

use chasm_shim_protocol::{Features, InputEvent, Key, KeyKind, Mods};
use gpui::{App, KeyBinding, Keystroke, Modifiers, actions};

use crate::pointer::Copy;

/// The key context of a terminal pane. Bindings in it, or in an enclosing
/// context, take keys before the program sees them: an app reserves a key
/// for itself by binding it here.
pub const KEY_CONTEXT: &str = "Terminal";

actions!(
    terminal,
    [
        /// Pastes text or a file path, bracketed when the program asks for it.
        Paste,
        /// Selects the scrollback and the screen.
        SelectAll,
        /// Drops the scrollback and the rows above the cursor.
        Clear,
    ]
);

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
actions!(
    terminal,
    [
        /// Pastes text from the primary selection, bracketed when the program asks for it.
        PastePrimary
    ]
);

/// Clipboard shortcut in a terminal pane.
pub const PASTE_KEY: &str = chasm_editor::by_platform!("cmd-v", "ctrl-shift-v");
const COPY_KEY: &str = chasm_editor::by_platform!("cmd-c", "ctrl-shift-c");

/// Bind clipboard actions and the find bar, leaving Ctrl+C to the program.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(PASTE_KEY, Paste, Some(KEY_CONTEXT)),
        KeyBinding::new(COPY_KEY, Copy, Some(KEY_CONTEXT)),
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        KeyBinding::new("shift-insert", PastePrimary, Some(KEY_CONTEXT)),
    ]);
    crate::find::bind_keys(cx);
}

/// What the key-down listener does with a keystroke.
#[derive(Debug, PartialEq)]
pub(crate) enum KeyDown {
    /// Send the event and stop propagation.
    Send(InputEvent),
    /// Let the platform's text input have it.
    TextInput,
    /// Not the terminal's: let it propagate.
    Ignore,
}

/// A key press left to the platform's text input.
#[derive(Debug)]
struct Pending {
    event: InputEvent,
    /// Whether Shift was down for it.
    shift: bool,
    /// The texts that are the keystroke's own: what it types, and gpui's
    /// `key_char`, which held keys insert and which ignores Caps Lock.
    texts: [String; 2],
}

/// The pane's keyboard state between events.
#[derive(Debug, Default)]
pub(crate) struct Keyboard {
    /// Option chords go to the program as Alt instead of composing.
    pub option_as_meta: bool,
    pending: Option<Pending>,
    /// Keys pressed and not yet released, as their press named them.
    down: Vec<Down>,
}

/// A key held down.
#[derive(Debug)]
struct Down {
    key: Key,
    /// Its press went to the program; one an input method or the app
    /// took didn't.
    sent: bool,
    /// Whether Shift was down when it was pressed.
    shift: bool,
}

impl Keyboard {
    /// `capslock` is whether Caps Lock is on.
    pub fn key_down(&mut self, keystroke: &Keystroke, is_held: bool, capslock: bool) -> KeyDown {
        self.pending = None;
        let m = keystroke.modifiers;
        let Some(mut key) = key(keystroke) else {
            return KeyDown::Ignore;
        };
        // Command and Globe chords are the app's and the system's; their
        // releases are too.
        if m.platform || m.function {
            self.hold(&key, m.shift);
            return KeyDown::Ignore;
        }
        let mut sent = false;
        if let Some(i) = self.held(&key, m.shift) {
            if is_held {
                key = self.down[i].key.clone();
            }
            sent = self.down[i].sent;
        }
        let mods = key_mods(keystroke);
        let Key::Char(c) = &key else {
            // macOS hands held named keys back through the text input as
            // fresh presses, so a key already down repeats.
            let kind = if self.press(&key, m.shift) {
                KeyKind::Press
            } else {
                KeyKind::Repeat
            };
            return KeyDown::Send(key_event(key, mods, None, kind, None, None));
        };
        // A held key whose press the program never had presses now.
        let kind = if is_held && sent {
            KeyKind::Repeat
        } else {
            KeyKind::Press
        };
        let (shifted, base) = alternates(keystroke, c);
        if m.control {
            self.press(&key, m.shift);
            return KeyDown::Send(key_event(key, mods, None, kind, shifted, base));
        }
        if m.alt && self.option_as_meta {
            // The character the key types without Option.
            let text = match shifted {
                Some(s) if m.shift => s.to_string(),
                _ => c.clone(),
            };
            self.press(&key, m.shift);
            return KeyDown::Send(key_event(key, mods, Some(text), kind, shifted, base));
        }
        self.hold(&key, m.shift);
        // Option composing: whatever it types is an input method's.
        if !m.alt
            && let Some(key_char) = keystroke.key_char.clone()
        {
            let text = match single(&key_char) {
                Some(c) if capslock && c.is_lowercase() => c.to_uppercase().collect(),
                _ => key_char.clone(),
            };
            self.pending = Some(Pending {
                event: key_event(key, mods, Some(text.clone()), kind, shifted, base),
                shift: m.shift,
                texts: [text, key_char],
            });
        }
        KeyDown::TextInput
    }

    /// The release of `keystroke`, if its press was sent.
    pub fn key_up(&mut self, keystroke: &Keystroke) -> Option<InputEvent> {
        self.pending = None;
        let i = self.held(&key(keystroke)?, keystroke.modifiers.shift)?;
        let Down { key, sent, .. } = self.down.swap_remove(i);
        if !sent {
            return None;
        }
        let (shifted, base) = match &key {
            Key::Char(c) => alternates(keystroke, c),
            _ => (None, None),
        };
        Some(key_event(
            key,
            key_mods(keystroke),
            None,
            KeyKind::Release,
            shifted,
            base,
        ))
    }

    /// The event for text the platform's text input inserted: the pending
    /// key when it's that key's own text, otherwise a commit.
    pub fn insert(&mut self, text: &str) -> Option<InputEvent> {
        let pending = self.pending.take();
        if text.is_empty() {
            return None;
        }
        match pending {
            Some(pending) if pending.texts.iter().any(|t| t == text) => {
                if let InputEvent::Key { key, .. } = &pending.event {
                    self.press(key, pending.shift);
                }
                Some(pending.event)
            }
            _ => Some(InputEvent::ImeCommit {
                text: text.to_owned(),
            }),
        }
    }

    /// Records `key`, pressed with Shift down or not, as down and sent;
    /// false if it already was.
    fn press(&mut self, key: &Key, shift: bool) -> bool {
        match self.down.iter_mut().find(|d| d.key == *key) {
            Some(d) => !std::mem::replace(&mut d.sent, true),
            None => {
                self.down.push(Down {
                    key: key.clone(),
                    sent: true,
                    shift,
                });
                true
            }
        }
    }

    /// Records `key` as down without its press sent, unless it is down.
    fn hold(&mut self, key: &Key, shift: bool) {
        if !self.down.iter().any(|d| d.key == *key) {
            self.down.push(Down {
                key: key.clone(),
                sent: false,
                shift,
            });
        }
    }

    /// The held key that `key`, a key's name now with Shift down or not,
    /// refers to: itself, or for a character key renamed by Shift, the
    /// only character key down that was pressed with Shift the other way.
    fn held(&self, key: &Key, shift: bool) -> Option<usize> {
        if let Some(i) = self.down.iter().position(|d| d.key == *key) {
            return Some(i);
        }
        if !matches!(key, Key::Char(_)) {
            return None;
        }
        let mut chars = (self.down.iter().enumerate())
            .filter(|(_, d)| matches!(d.key, Key::Char(_)) && d.shift != shift)
            .map(|(i, _)| i);
        chars.next().filter(|_| chars.next().is_none())
    }

    /// `event` from this keyboard wasn't delivered: its key isn't down in
    /// the program.
    pub fn undelivered(&mut self, event: &InputEvent) {
        if let InputEvent::Key {
            key,
            kind: KeyKind::Press,
            ..
        } = event
        {
            self.down.retain(|d| d.key != *key);
        }
    }

    /// The pending key started a composition instead of typing.
    pub fn compose(&mut self) {
        self.pending = None;
    }

    /// Forgets keys held and pending: on losing focus, when their releases
    /// will go elsewhere.
    pub fn reset(&mut self) {
        self.pending = None;
        self.down.clear();
    }
}

/// The press and release of `keystroke` as the program reads them, for
/// handing it a key a binding took; `None` for keys the protocol has no
/// name for.
pub fn key_events(keystroke: &Keystroke) -> Option<[InputEvent; 2]> {
    let key = key(keystroke)?;
    let mods = key_mods(keystroke);
    let event = |kind| key_event(key.clone(), mods, None, kind, None, None);
    Some([event(KeyKind::Press), event(KeyKind::Release)])
}

fn key_event(
    key: Key,
    mods: Mods,
    text: Option<String>,
    kind: KeyKind,
    shifted_key: Option<char>,
    base_layout_key: Option<char>,
) -> InputEvent {
    InputEvent::Key {
        key,
        mods,
        text,
        kind,
        shifted_key,
        base_layout_key,
    }
}

/// The protocol key for gpui's key name; `None` for keys the protocol
/// has no name for.
fn key(keystroke: &Keystroke) -> Option<Key> {
    Some(match keystroke.key.as_str() {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "escape" => Key::Escape,
        "insert" => Key::Insert,
        "delete" => Key::Delete,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "space" => Key::Char(" ".into()),
        name if name.len() > 1 && name.starts_with('f') => {
            let n: u8 = name[1..].parse().ok()?;
            if !(1..=35).contains(&n) {
                return None;
            }
            Key::F(n)
        }
        name if name.chars().count() == 1 => match layout_char(keystroke) {
            Some((c, _)) => Key::Char(c.to_lowercase().collect()),
            None => Key::Char(name.to_lowercase()),
        },
        _ => return None,
    })
}

/// On a layout that isn't ASCII (Russian, Greek), gpui names the key by
/// the US layout's character and puts the layout's in `key_char`: the
/// layout's character and the US one.
fn layout_char(keystroke: &Keystroke) -> Option<(char, char)> {
    let m = keystroke.modifiers;
    if m.alt || m.control {
        return None;
    }
    let base = single(&keystroke.key).filter(char::is_ascii)?;
    let typed = single(keystroke.key_char.as_deref()?).filter(|c| c.is_alphabetic())?;
    (!typed.is_ascii()).then_some((typed, base))
}

/// The kitty alternate keys gpui's keystroke reveals for character key
/// `c`: the key with Shift, while Shift is held, and its US layout key.
fn alternates(keystroke: &Keystroke, c: &str) -> (Option<char>, Option<char>) {
    let shift = keystroke.modifiers.shift || shift_dropped(keystroke);
    if let Some((typed, base)) = layout_char(keystroke) {
        let shifted = shift.then_some(typed).filter(|s| c.chars().ne([*s]));
        // With Shift dropped, gpui's US key is the shifted one (`{`, not
        // `[`), which isn't the base key.
        let base = Some(base).filter(|b| !shift_dropped(keystroke) && c.chars().ne([*b]));
        return (shifted, base);
    }
    let shifted = single(&keystroke.key)
        .filter(|k| shift && k.is_alphabetic())
        .map(|k| k.to_uppercase().next().unwrap_or(k))
        .filter(|s| c.chars().ne([*s]));
    (shifted, None)
}

/// gpui keeps Shift only on ASCII letters: other shifted keys arrive
/// shifted, without it (`!`, not Shift-1). A letter that arrives
/// uppercase (`Ö`, or a Russian letter on a US punctuation key) was typed
/// with Shift.
fn shift_dropped(keystroke: &Keystroke) -> bool {
    let typed = layout_char(keystroke).map(|(typed, _)| typed);
    let typed = typed.or_else(|| single(&keystroke.key));
    !keystroke.modifiers.shift && typed.is_some_and(char::is_uppercase)
}

/// The protocol modifiers of `keystroke`, with the Shift gpui dropped
/// from uppercase letters.
fn key_mods(keystroke: &Keystroke) -> Mods {
    let mut mods = mods(keystroke.modifiers);
    if shift_dropped(keystroke) {
        mods.0 |= Mods::SHIFT;
    }
    mods
}

fn single(s: &str) -> Option<char> {
    let mut chars = s.chars();
    chars.next().filter(|_| chars.next().is_none())
}

/// The protocol modifiers held in `m`.
pub(crate) fn mods(m: Modifiers) -> Mods {
    let mut bits = 0;
    for (on, bit) in [
        (m.shift, Mods::SHIFT),
        (m.alt, Mods::ALT),
        (m.control, Mods::CTRL),
        (m.platform, Mods::SUPER),
    ] {
        if on {
            bits |= bit;
        }
    }
    Mods(bits)
}

/// `event` as a shim with `features` takes it: without key events, a
/// repeat is a press and a release isn't sent; without IME commits, a
/// commit is typed as one key per character.
pub(crate) fn fit(event: InputEvent, features: Features) -> Vec<InputEvent> {
    match event {
        InputEvent::Key { kind, .. }
            if kind != KeyKind::Press && !features.contains(Features::KEY_EVENTS) =>
        {
            let mut event = event;
            match &mut event {
                InputEvent::Key { kind, .. } if *kind == KeyKind::Repeat => {
                    *kind = KeyKind::Press;
                    vec![event]
                }
                _ => vec![],
            }
        }
        InputEvent::ImeCommit { text } if !features.contains(Features::IME_COMMIT) => text
            .chars()
            .map(|c| InputEvent::key(Key::Char(c.into()), Mods::default(), Some(c.into())))
            .collect(),
        event => vec![event],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(key: &str, key_char: Option<&str>, f: impl FnOnce(&mut Modifiers)) -> Keystroke {
        let mut modifiers = Modifiers::default();
        f(&mut modifiers);
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    fn plain(key: &str, key_char: Option<&str>) -> Keystroke {
        ks(key, key_char, |_| {})
    }

    fn press(key: Key, mods: u8, text: Option<&str>) -> InputEvent {
        key_event(
            key,
            Mods(mods),
            text.map(Into::into),
            KeyKind::Press,
            None,
            None,
        )
    }

    fn char_key(c: &str) -> Key {
        Key::Char(c.into())
    }

    #[test]
    fn typed_key_is_sent_once_with_its_text_and_releases() {
        let mut kb = Keyboard::default();
        let a = plain("a", Some("a"));
        assert_eq!(kb.key_down(&a, false, false), KeyDown::TextInput);
        assert_eq!(kb.insert("a"), Some(press(char_key("a"), 0, Some("a"))));
        // Nothing pending is left to insert twice.
        assert_eq!(
            kb.insert("a"),
            Some(InputEvent::ImeCommit { text: "a".into() })
        );
        let release = kb.key_up(&a).unwrap();
        assert!(matches!(
            release,
            InputEvent::Key {
                kind: KeyKind::Release,
                text: None,
                ..
            }
        ));
        assert_eq!(kb.key_up(&a), None);
    }

    #[test]
    fn held_key_repeats_with_text() {
        let mut kb = Keyboard::default();
        let j = plain("j", Some("j"));
        kb.key_down(&j, false, false);
        kb.insert("j");
        assert_eq!(kb.key_down(&j, true, false), KeyDown::TextInput);
        let InputEvent::Key { kind, text, .. } = kb.insert("j").unwrap() else {
            panic!()
        };
        assert_eq!((kind, text.as_deref()), (KeyKind::Repeat, Some("j")));
    }

    #[test]
    fn shifted_letter_carries_its_alternate() {
        let mut kb = Keyboard::default();
        kb.key_down(&ks("a", Some("A"), |m| m.shift = true), false, false);
        let InputEvent::Key {
            key,
            mods,
            text,
            shifted_key,
            ..
        } = kb.insert("A").unwrap()
        else {
            panic!()
        };
        assert_eq!(key, char_key("a"));
        assert_eq!(mods, Mods(Mods::SHIFT));
        assert_eq!(text.as_deref(), Some("A"));
        assert_eq!(shifted_key, Some('A'));
    }

    #[test]
    fn finnish_altgr_and_composed_text_are_not_meta_chords() {
        // XKB's level-three modifier is separate from Mod1 (Alt). GPUI
        // names non-ASCII symbols after the US key at the same position.
        let mut kb = Keyboard {
            option_as_meta: true,
            ..Default::default()
        };
        for (name, text) in [("@", "@"), ("e", "€")] {
            let key = plain(name, Some(text));
            assert_eq!(kb.key_down(&key, false, false), KeyDown::TextInput);
            assert_eq!(kb.insert(text), Some(press(char_key(name), 0, Some(text))));
            assert!(kb.key_up(&key).is_some());
        }
        kb.compose();
        let composed = plain("eacute", Some("é"));
        assert_eq!(kb.key_down(&composed, false, false), KeyDown::Ignore);
        assert_eq!(
            kb.insert("é"),
            Some(InputEvent::ImeCommit { text: "é".into() })
        );
        assert_eq!(kb.key_up(&composed), None);
        let interrupt = ks("c", None, |m| m.control = true);
        assert_eq!(
            kb.key_down(&interrupt, false, false),
            KeyDown::Send(press(char_key("c"), Mods::CTRL, None))
        );
    }

    #[test]
    fn dead_key_composes_and_commits_once() {
        let mut kb = Keyboard::default();
        // US Option-e: Option composes, nothing is pending.
        let opt_e = ks("e", Some("´"), |m| m.alt = true);
        assert_eq!(kb.key_down(&opt_e, false, false), KeyDown::TextInput);
        kb.compose();
        // The next `e` goes to the composition, not the listener.
        assert_eq!(
            kb.insert("é"),
            Some(InputEvent::ImeCommit { text: "é".into() })
        );
        assert_eq!(kb.key_up(&opt_e), None);
    }

    #[test]
    fn dead_key_without_option_is_left_to_compose() {
        let mut kb = Keyboard::default();
        // A layout's own dead key (US International `'`).
        let quote = plain("'", Some("'"));
        assert_eq!(kb.key_down(&quote, false, false), KeyDown::TextInput);
        kb.compose();
        assert_eq!(kb.key_up(&quote), None);
        // A commit that isn't the key's own text isn't the key.
        kb.key_down(&plain("e", Some("e")), false, false);
        assert_eq!(
            kb.insert("é"),
            Some(InputEvent::ImeCommit { text: "é".into() })
        );
    }

    #[test]
    fn option_composes_by_default_and_is_meta_when_asked() {
        let mut kb = Keyboard::default();
        let opt_b = ks("b", Some("∫"), |m| m.alt = true);
        assert_eq!(kb.key_down(&opt_b, false, false), KeyDown::TextInput);
        assert_eq!(
            kb.insert("∫"),
            Some(InputEvent::ImeCommit { text: "∫".into() })
        );
        kb.option_as_meta = true;
        assert_eq!(
            kb.key_down(&opt_b, false, false),
            KeyDown::Send(press(char_key("b"), Mods::ALT, Some("b")))
        );
        let opt_shift_b = ks("b", Some("ı"), |m| {
            m.alt = true;
            m.shift = true;
        });
        let KeyDown::Send(InputEvent::Key { text, .. }) = kb.key_down(&opt_shift_b, false, false)
        else {
            panic!()
        };
        assert_eq!(text.as_deref(), Some("B"));
    }

    #[test]
    fn named_keys_and_ctrl_chords_are_sent_without_text() {
        let mut kb = Keyboard::default();
        for (name, key) in [
            ("escape", Key::Escape),
            ("enter", Key::Enter),
            ("tab", Key::Tab),
            ("backspace", Key::Backspace),
            ("pageup", Key::PageUp),
            ("f5", Key::F(5)),
            ("f35", Key::F(35)),
        ] {
            // gpui gives Enter and Tab key_char.
            let key_char = matches!(name, "enter" | "tab").then_some("x");
            assert_eq!(
                kb.key_down(&plain(name, key_char), false, false),
                KeyDown::Send(press(key, 0, None)),
                "{name}"
            );
        }
        let ctrl_w = ks("w", None, |m| m.control = true);
        assert_eq!(
            kb.key_down(&ctrl_w, false, false),
            KeyDown::Send(press(char_key("w"), Mods::CTRL, None))
        );
        let ctrl_space = ks("space", Some(" "), |m| m.control = true);
        assert_eq!(
            kb.key_down(&ctrl_space, false, false),
            KeyDown::Send(press(char_key(" "), Mods::CTRL, None))
        );
        let opt_left = ks("left", None, |m| m.alt = true);
        assert_eq!(
            kb.key_down(&opt_left, false, false),
            KeyDown::Send(press(Key::Left, Mods::ALT, None))
        );
    }

    #[test]
    fn named_key_handed_back_as_a_press_repeats_while_down() {
        let mut kb = Keyboard::default();
        let left = plain("left", None);
        kb.key_down(&left, false, false);
        let KeyDown::Send(InputEvent::Key { kind, .. }) = kb.key_down(&left, false, false) else {
            panic!()
        };
        assert_eq!(kind, KeyKind::Repeat);
        assert!(kb.key_up(&left).is_some());
        let KeyDown::Send(InputEvent::Key { kind, .. }) = kb.key_down(&left, false, false) else {
            panic!()
        };
        assert_eq!(kind, KeyKind::Press);
    }

    #[test]
    fn command_chords_and_unknown_keys_are_ignored() {
        let mut kb = Keyboard::default();
        let cmd_v = ks("v", None, |m| m.platform = true);
        assert_eq!(kb.key_down(&cmd_v, false, false), KeyDown::Ignore);
        assert_eq!(kb.key_up(&cmd_v), None);
        // ⌃⌘ chords, the app's pane keys, aren't the program's either.
        for key in ["h", "j", "k", "l", "up", "down", "left", "right"] {
            let chord = ks(key, None, |m| {
                m.control = true;
                m.platform = true;
            });
            assert_eq!(kb.key_down(&chord, false, false), KeyDown::Ignore, "{key}");
            assert_eq!(kb.key_up(&chord), None, "{key}");
        }
        assert_eq!(
            kb.key_down(&plain("f36", None), false, false),
            KeyDown::Ignore
        );
        assert_eq!(
            kb.key_down(&plain("capslock", None), false, false),
            KeyDown::Ignore
        );
    }

    #[test]
    fn non_ascii_layout_reports_its_key_and_the_us_key() {
        let mut kb = Keyboard::default();
        // Russian: gpui names the key `c` and types `с`.
        kb.key_down(&plain("c", Some("с")), false, false);
        let InputEvent::Key {
            key,
            base_layout_key,
            ..
        } = kb.insert("с").unwrap()
        else {
            panic!()
        };
        assert_eq!(key, char_key("с"));
        assert_eq!(base_layout_key, Some('c'));
        // Shifted, the key is still unshifted.
        kb.key_down(&ks("c", Some("С"), |m| m.shift = true), false, false);
        let InputEvent::Key {
            key, shifted_key, ..
        } = kb.insert("С").unwrap()
        else {
            panic!()
        };
        assert_eq!(key, char_key("с"));
        assert_eq!(shifted_key, Some('С'));
    }

    #[test]
    fn reset_forgets_held_keys() {
        let mut kb = Keyboard::default();
        let a = plain("a", Some("a"));
        kb.key_down(&a, false, false);
        kb.insert("a");
        kb.reset();
        assert_eq!(kb.key_up(&a), None);
    }

    #[test]
    fn events_fit_the_negotiated_features() {
        let repeat = key_event(
            char_key("a"),
            Mods(0),
            Some("a".into()),
            KeyKind::Repeat,
            None,
            None,
        );
        let release = key_event(char_key("a"), Mods(0), None, KeyKind::Release, None, None);
        assert_eq!(
            fit(repeat.clone(), Features::EMPTY),
            vec![press(char_key("a"), 0, Some("a"))]
        );
        assert_eq!(fit(release.clone(), Features::EMPTY), vec![]);
        assert_eq!(
            fit(release.clone(), Features::KEY_EVENTS),
            vec![release.clone()]
        );
        let commit = InputEvent::ImeCommit {
            text: "日本".into(),
        };
        assert_eq!(
            fit(commit.clone(), Features::EMPTY),
            vec![
                press(char_key("日"), 0, Some("日")),
                press(char_key("本"), 0, Some("本"))
            ]
        );
        assert_eq!(
            fit(commit.clone(), Features::IME_COMMIT),
            vec![commit.clone()]
        );
    }

    #[test]
    fn caps_lock_types_uppercase_on_press_and_repeat() {
        let mut kb = Keyboard::default();
        let a = plain("a", Some("a"));
        kb.key_down(&a, false, true);
        // AppKit types `A`.
        let InputEvent::Key { text, .. } = kb.insert("A").unwrap() else {
            panic!()
        };
        assert_eq!(text.as_deref(), Some("A"));
        // gpui inserts a held key's `key_char`, without Caps Lock.
        kb.key_down(&a, true, true);
        let InputEvent::Key { kind, text, .. } = kb.insert("a").unwrap() else {
            panic!()
        };
        assert_eq!((kind, text.as_deref()), (KeyKind::Repeat, Some("A")));
        assert!(kb.key_up(&a).is_some());
    }

    #[test]
    fn uppercase_letter_without_shift_was_shifted() {
        let mut kb = Keyboard::default();
        // German Shift-ö: gpui drops Shift and names the key `Ö`.
        kb.key_down(&plain("Ö", Some("Ö")), false, false);
        let InputEvent::Key {
            key,
            mods,
            shifted_key,
            ..
        } = kb.insert("Ö").unwrap()
        else {
            panic!()
        };
        assert_eq!(key, char_key("ö"));
        assert_eq!(mods, Mods(Mods::SHIFT));
        assert_eq!(shifted_key, Some('Ö'));
        // Released after Shift, it's still the same key.
        assert!(kb.key_up(&plain("ö", Some("ö"))).is_some());
    }

    fn shifted(key: &str) -> Keystroke {
        ks(key, Some(key), |m| m.shift = true)
    }

    #[test]
    fn key_renamed_by_a_modifier_change_repeats_and_releases_as_pressed() {
        let mut kb = Keyboard::default();
        // Shift-1: gpui names it `!`.
        kb.key_down(&shifted("!"), false, false);
        kb.insert("!").unwrap();
        // Shift released while it's held: it repeats and releases as `1`.
        kb.key_down(&plain("1", Some("1")), true, false);
        let Some(InputEvent::Key { key, kind, .. }) = kb.insert("1") else {
            panic!()
        };
        assert_eq!((key, kind), (char_key("!"), KeyKind::Repeat));
        let Some(InputEvent::Key { key, kind, .. }) = kb.key_up(&plain("1", Some("1"))) else {
            panic!()
        };
        assert_eq!((key, kind), (char_key("!"), KeyKind::Release));
        assert!(kb.down.is_empty());
    }

    #[test]
    fn renamed_release_is_not_guessed_among_several_keys() {
        // Two keys pressed with Shift: either could be the `1`.
        let mut kb = Keyboard::default();
        for k in ["!", "@"] {
            kb.key_down(&shifted(k), false, false);
            kb.insert(k).unwrap();
        }
        assert_eq!(kb.key_up(&plain("1", Some("1"))), None);
        // One pressed without Shift isn't renamed by releasing it.
        let mut kb = Keyboard::default();
        kb.key_down(&shifted("!"), false, false);
        kb.insert("!").unwrap();
        kb.key_down(&plain("a", Some("a")), false, false);
        kb.insert("a").unwrap();
        let Some(InputEvent::Key { key, .. }) = kb.key_up(&plain("1", Some("1"))) else {
            panic!()
        };
        assert_eq!(key, char_key("!"));
        // A key an input method took counts as down, and doesn't release.
        let mut kb = Keyboard::default();
        let opt_e = ks("e", Some("´"), |m| m.alt = true);
        kb.key_down(&opt_e, false, false);
        kb.compose();
        assert_eq!(kb.key_up(&shifted("E")), None);
        assert!(kb.down.is_empty());
    }

    #[test]
    fn an_app_chord_releases_nothing_held() {
        let mut kb = Keyboard::default();
        kb.key_down(&plain("a", Some("a")), false, false);
        kb.insert("a").unwrap();
        // ⌘C: the app's, down and up.
        let cmd_c = ks("c", Some("c"), |m| m.platform = true);
        assert!(matches!(kb.key_down(&cmd_c, false, false), KeyDown::Ignore));
        assert_eq!(kb.key_up(&plain("c", Some("c"))), None);
        // A binding that took the press: its release names no key down.
        assert_eq!(kb.key_up(&plain("v", Some("v"))), None);
        assert!(kb.key_up(&plain("a", Some("a"))).is_some());
    }

    #[test]
    fn a_held_key_first_sent_presses() {
        let mut kb = Keyboard::default();
        // Option-e starts a composition; Option is let go and it repeats.
        kb.key_down(&ks("e", Some("´"), |m| m.alt = true), false, false);
        kb.compose();
        kb.key_down(&plain("e", Some("e")), true, false);
        let Some(InputEvent::Key { kind, .. }) = kb.insert("e") else {
            panic!()
        };
        assert_eq!(kind, KeyKind::Press);
        kb.key_down(&plain("e", Some("e")), true, false);
        let Some(InputEvent::Key { kind, .. }) = kb.insert("e") else {
            panic!()
        };
        assert_eq!(kind, KeyKind::Repeat);
    }

    #[test]
    fn undelivered_press_is_not_down() {
        let mut kb = Keyboard::default();
        let f5 = plain("f5", None);
        let KeyDown::Send(event) = kb.key_down(&f5, false, false) else {
            panic!()
        };
        kb.undelivered(&event);
        assert_eq!(kb.key_up(&f5), None);
    }
}
