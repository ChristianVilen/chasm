//! Turns client [`InputEvent`]s into the bytes the program on the PTY
//! expects, according to the modes it has set: cursor key mode, bracketed
//! paste, focus and mouse reporting, and kitty keyboard flags.
//!
//! The kitty flags are the ones in effect when the event arrives, so a
//! program pushing or popping them changes how the next key reads. Repeats
//! read as presses, and releases send nothing, unless the program asked
//! for event types.

use std::fmt::Write as _;

use alacritty_terminal::term::TermMode;
use chasm_shim_protocol::{Button, InputEvent, Key, KeyKind, Mods, MouseKind};

const CSI: &str = "\x1b[";

/// The bytes for `event`, empty when the program asked for none of it.
/// `Theme` is not input and encodes to nothing. Committed IME text is typed
/// as is, never bracketed like a paste.
pub fn encode(event: &InputEvent, mode: TermMode) -> Vec<u8> {
    match event {
        InputEvent::Key {
            key,
            mods,
            text,
            kind,
            shifted_key,
            base_layout_key,
        } => key_bytes(
            &KeyEvent {
                key,
                mods: *mods,
                text: text.as_deref(),
                kind: *kind,
                shifted: *shifted_key,
                base: *base_layout_key,
            },
            mode,
        ),
        InputEvent::Mouse {
            col,
            row,
            button,
            kind,
            mods,
        } => mouse(*col, *row, *button, *kind, *mods, mode),
        InputEvent::Paste(text) => paste(text, mode),
        InputEvent::ImeCommit { text } => text.as_bytes().to_vec(),
        InputEvent::Focus(focused) if mode.contains(TermMode::FOCUS_IN_OUT) => {
            if *focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec()
        }
        InputEvent::Focus(_) | InputEvent::Theme { .. } => Vec::new(),
    }
}

/// The bytes that run `command` from a shell's empty line: pasted whole,
/// then Enter. A line editor that doesn't take pastes gets each line break
/// and tab quoted (`^V`), so that it keeps them too.
pub fn command(command: &str, mode: TermMode) -> Vec<u8> {
    let mut bytes = if mode.contains(TermMode::BRACKETED_PASTE) {
        paste(command, mode)
    } else {
        let mut bytes = Vec::with_capacity(command.len() + 1);
        for b in command.bytes() {
            if b < b' ' || b == 0x7f {
                bytes.push(0x16);
            }
            bytes.push(b);
        }
        bytes
    };
    bytes.push(b'\r');
    bytes
}

struct KeyEvent<'a> {
    key: &'a Key,
    mods: Mods,
    text: Option<&'a str>,
    kind: KeyKind,
    shifted: Option<char>,
    base: Option<char>,
}

/// The xterm modifier parameter: 1 plus the modifier bits, which `Mods`
/// lays out in xterm's order.
fn param(mods: Mods) -> u8 {
    1 + (mods.0 & 0xf)
}

fn has(mods: Mods, bit: u8) -> bool {
    mods.0 & bit != 0
}

fn key_bytes(ev: &KeyEvent, mode: TermMode) -> Vec<u8> {
    let (key, mods) = (ev.key, ev.mods);
    let disambiguate = mode.contains(TermMode::DISAMBIGUATE_ESC_CODES);
    let report_all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let events = mode.contains(TermMode::REPORT_EVENT_TYPES);
    let release = ev.kind == KeyKind::Release;
    // Kitty's event type, sent only to a program that asked for it.
    let event = match ev.kind {
        _ if !events => None,
        KeyKind::Press => None,
        KeyKind::Repeat => Some(2),
        KeyKind::Release => Some(3),
    };
    let m = param(mods);
    // Unmodified Enter, Tab and Backspace report releases only when every
    // key is an escape code, so a shell can still read `reset` and Enter
    // after a program left the flags set.
    if release
        && (!events
            || (!report_all && m == 1 && matches!(key, Key::Enter | Key::Tab | Key::Backspace)))
    {
        return Vec::new();
    }
    let kitty = disambiguate || report_all || events;
    let alt = has(mods, Mods::ALT);
    let ctrl = has(mods, Mods::CTRL);
    // `CSI n ; m[:event] final`, leaving out a default `1 ; 1`.
    let csi = |n: &str, last: char| -> Vec<u8> {
        let mut out = CSI.to_owned();
        match (n, m, event) {
            ("1", 1, None) => {}
            (n, 1, None) => out.push_str(n),
            (n, m, None) => write!(out, "{n};{m}").unwrap(),
            (n, m, Some(event)) => write!(out, "{n};{m}:{event}").unwrap(),
        }
        out.push(last);
        out.into_bytes()
    };
    // Cursor keys and F1-F4: SS3 in application mode or unmodified F keys,
    // which has no room for an event type.
    let ss3_or_csi = |last: char, ss3: bool| -> Vec<u8> {
        if m == 1 && event.is_none() && ss3 {
            format!("\x1bO{last}").into_bytes()
        } else {
            csi("1", last)
        }
    };
    // Text with an ESC prefix for Alt.
    let legacy = |bytes: &[u8]| -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        if alt {
            out.push(0x1b);
        }
        out.extend_from_slice(bytes);
        out
    };
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    // Every release reaching the match is reported, so it takes an escape
    // code even where its press is text.
    match key {
        Key::Up => ss3_or_csi('A', app_cursor),
        Key::Down => ss3_or_csi('B', app_cursor),
        Key::Right => ss3_or_csi('C', app_cursor),
        Key::Left => ss3_or_csi('D', app_cursor),
        Key::Home => ss3_or_csi('H', app_cursor),
        Key::End => ss3_or_csi('F', app_cursor),
        Key::Insert => csi("2", '~'),
        Key::Delete => csi("3", '~'),
        Key::PageUp => csi("5", '~'),
        Key::PageDown => csi("6", '~'),
        // `CSI 1 ; m R` would read as a cursor position report.
        Key::F(3) if kitty => csi("13", '~'),
        Key::F(n @ 1..=4) => ss3_or_csi(char::from(b'P' + n - 1), true),
        Key::F(n @ 13..=35) if kitty => csi(&(57376 + u32::from(*n) - 13).to_string(), 'u'),
        Key::F(n) => match f_key_code(*n) {
            Some(code) => csi(&code.to_string(), '~'),
            None => Vec::new(),
        },
        Key::Escape if disambiguate || report_all || release => csi("27", 'u'),
        Key::Escape => legacy(b"\x1b"),
        Key::Enter | Key::Tab | Key::Backspace
            if report_all || release || (disambiguate && m != 1) =>
        {
            let code = match key {
                Key::Enter => "13",
                Key::Tab => "9",
                _ => "127",
            };
            csi(code, 'u')
        }
        Key::Enter if mode.contains(TermMode::LINE_FEED_NEW_LINE) => legacy(b"\r\n"),
        Key::Enter => legacy(b"\r"),
        Key::Tab if has(mods, Mods::SHIFT) => legacy(b"\x1b[Z"),
        Key::Tab => legacy(b"\t"),
        Key::Backspace if ctrl => legacy(b"\x08"),
        Key::Backspace => legacy(b"\x7f"),
        Key::Char(c) if c.is_empty() => Vec::new(),
        Key::Char(c) => {
            let modified = mods.0 & (Mods::ALT | Mods::CTRL | Mods::SUPER) != 0;
            // A repeat typing text types it again; any other repeat, like
            // a release, needs an escape code to carry its event type.
            let typed = ev.kind == KeyKind::Repeat && ev.text.is_some_and(printable);
            if report_all || (disambiguate && modified) || (event.is_some() && !typed) {
                kitty_char(c, ev, event, mode)
            } else if ctrl {
                // A key of another layout controls like its US key.
                let mut chars = c.chars();
                let ch = chars.next().filter(|_| chars.next().is_none());
                match ch
                    .and_then(control_byte)
                    .or_else(|| ev.base.and_then(control_byte))
                {
                    Some(b) => legacy(&[b]),
                    None => legacy(ev.text.unwrap_or(c).as_bytes()),
                }
            } else {
                legacy(ev.text.unwrap_or(c).as_bytes())
            }
        }
    }
}

/// `CSI code[:shifted[:base]] ; m[:event] [; text] u` for character key
/// `c`. Alternate keys are left out when they equal `code`, and text from a
/// release.
fn kitty_char(c: &str, ev: &KeyEvent, event: Option<u8>, mode: TermMode) -> Vec<u8> {
    let code = c
        .chars()
        .next()
        .map_or(0, |ch| u32::from(ch.to_ascii_lowercase()));
    let mut out = format!("{CSI}{code}");
    if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) {
        let other = |key: Option<char>| key.map(u32::from).filter(|&k| k != code);
        let shifted = other(ev.shifted.filter(|_| has(ev.mods, Mods::SHIFT)));
        match (shifted, other(ev.base)) {
            (Some(shifted), Some(base)) => write!(out, ":{shifted}:{base}").unwrap(),
            (Some(shifted), None) => write!(out, ":{shifted}").unwrap(),
            (None, Some(base)) => write!(out, "::{base}").unwrap(),
            (None, None) => {}
        }
    }
    let text = ev.text.filter(|t| {
        ev.kind != KeyKind::Release
            && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT)
            && !t.is_empty()
            && t.chars().all(|ch| !ch.is_control())
    });
    let m = param(ev.mods);
    if m != 1 || event.is_some() || text.is_some() {
        write!(out, ";{m}").unwrap();
    }
    if let Some(event) = event {
        write!(out, ":{event}").unwrap();
    }
    if let Some(text) = text {
        let cps: Vec<String> = text.chars().map(|ch| u32::from(ch).to_string()).collect();
        write!(out, ";{}", cps.join(":")).unwrap();
    }
    out.push('u');
    out.into_bytes()
}

/// The `CSI n ~` code of F5 to F20.
fn f_key_code(n: u8) -> Option<u8> {
    Some(match n {
        5 => 15,
        6 => 17,
        7 => 18,
        8 => 19,
        9 => 20,
        10 => 21,
        11 => 23,
        12 => 24,
        13 => 25,
        14 => 26,
        15 => 28,
        16 => 29,
        17 => 31,
        18 => 32,
        19 => 33,
        20 => 34,
        _ => return None,
    })
}

/// Whether key text is something to type: not empty and not a control
/// character, as the text of Ctrl+C would be.
fn printable(text: &str) -> bool {
    text.chars().next().is_some_and(|ch| !ch.is_control())
}

/// The C0 byte Ctrl turns a key into, if any.
fn control_byte(ch: char) -> Option<u8> {
    Some(match ch.to_ascii_lowercase() {
        ch @ 'a'..='z' => ch as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // Without ESC the text can't end the paste early.
        let body: String = text.chars().filter(|&c| c != '\x1b').collect();
        format!("{CSI}200~{body}{CSI}201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

fn mouse(
    col: u16,
    row: u16,
    button: Button,
    kind: MouseKind,
    mods: Mods,
    mode: TermMode,
) -> Vec<u8> {
    let wheel = matches!(
        button,
        Button::WheelUp | Button::WheelDown | Button::WheelLeft | Button::WheelRight
    );
    if !mode.intersects(TermMode::MOUSE_MODE) {
        // Programs on the alternate screen that don't take the mouse
        // scroll with the arrow keys instead.
        let scroll = mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            && kind == MouseKind::Press;
        let arrow = match button {
            Button::WheelUp => 'A',
            Button::WheelDown => 'B',
            _ => return Vec::new(),
        };
        if !scroll {
            return Vec::new();
        }
        let ss3 = mode.contains(TermMode::APP_CURSOR);
        return if ss3 {
            format!("\x1bO{arrow}")
        } else {
            format!("{CSI}{arrow}")
        }
        .into_bytes();
    }
    let reported = match kind {
        MouseKind::Motion if button == Button::None => mode.contains(TermMode::MOUSE_MOTION),
        MouseKind::Motion => mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG),
        MouseKind::Release => !wheel,
        MouseKind::Press => button != Button::None,
    };
    if !reported {
        return Vec::new();
    }
    let mut code: u32 = match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
        Button::None => 3,
        Button::WheelUp => 64,
        Button::WheelDown => 65,
        Button::WheelLeft => 66,
        Button::WheelRight => 67,
    };
    if has(mods, Mods::SHIFT) {
        code += 4;
    }
    if has(mods, Mods::ALT) {
        code += 8;
    }
    if has(mods, Mods::CTRL) {
        code += 16;
    }
    if kind == MouseKind::Motion {
        code += 32;
    }
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let last = if kind == MouseKind::Release { 'm' } else { 'M' };
        return format!("{CSI}<{code};{x};{y}{last}").into_bytes();
    }
    if kind == MouseKind::Release {
        // The legacy encodings don't say which button was released.
        code = (code & !0b11) | 3;
    }
    let mut out = b"\x1b[M".to_vec();
    for value in [code, x, y] {
        let value = value + 32;
        if mode.contains(TermMode::UTF8_MOUSE) {
            // xterm's UTF-8 mode goes up to 2015 cells.
            let Some(ch) = char::from_u32(value).filter(|_| value < 2048) else {
                return Vec::new();
            };
            let mut buf = [0; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        } else {
            let Ok(byte) = u8::try_from(value) else {
                return Vec::new();
            };
            out.push(byte);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, mods: u8, text: Option<&str>, mode: TermMode) -> String {
        let event = InputEvent::key(key, Mods(mods), text.map(Into::into));
        String::from_utf8(encode(&event, mode)).unwrap()
    }

    fn ch(c: &str) -> Key {
        Key::Char(c.into())
    }

    const NONE: TermMode = TermMode::empty();
    const DISAMBIGUATE: TermMode = TermMode::DISAMBIGUATE_ESC_CODES;
    const ALL: TermMode = TermMode::REPORT_ALL_KEYS_AS_ESC;

    #[test]
    fn legacy_keys() {
        let cases = [
            (ch("a"), 0, Some("a"), NONE, "a"),
            (ch("a"), Mods::SHIFT, Some("A"), NONE, "A"),
            (ch("c"), Mods::CTRL, None, NONE, "\x03"),
            (ch("["), Mods::CTRL, None, NONE, "\x1b"),
            (ch(" "), Mods::CTRL, None, NONE, "\0"),
            (ch("x"), Mods::ALT, Some("x"), NONE, "\x1bx"),
            (ch("x"), Mods::ALT | Mods::CTRL, None, NONE, "\x1b\x18"),
            (Key::Enter, 0, None, NONE, "\r"),
            (Key::Enter, 0, None, TermMode::LINE_FEED_NEW_LINE, "\r\n"),
            (Key::Tab, Mods::SHIFT, None, NONE, "\x1b[Z"),
            (Key::Tab, Mods::SHIFT | Mods::ALT, None, NONE, "\x1b\x1b[Z"),
            (Key::Char(String::new()), 0, None, NONE, ""),
            (Key::Backspace, 0, None, NONE, "\x7f"),
            (Key::Backspace, Mods::CTRL, None, NONE, "\x08"),
            (Key::Escape, 0, None, NONE, "\x1b"),
            (Key::Up, 0, None, NONE, "\x1b[A"),
            (Key::Up, 0, None, TermMode::APP_CURSOR, "\x1bOA"),
            (Key::Up, Mods::CTRL, None, TermMode::APP_CURSOR, "\x1b[1;5A"),
            (Key::End, Mods::SHIFT, None, NONE, "\x1b[1;2F"),
            (Key::Delete, 0, None, NONE, "\x1b[3~"),
            (Key::PageUp, Mods::ALT, None, NONE, "\x1b[5;3~"),
            (Key::F(1), 0, None, NONE, "\x1bOP"),
            (Key::F(4), Mods::SHIFT, None, NONE, "\x1b[1;2S"),
            (Key::F(5), 0, None, NONE, "\x1b[15~"),
            (Key::F(12), Mods::CTRL, None, NONE, "\x1b[24;5~"),
            (Key::F(30), 0, None, NONE, ""),
        ];
        for (k, mods, text, mode, want) in cases {
            assert_eq!(
                key(k.clone(), mods, text, mode),
                want,
                "{k:?} {mods} {mode:?}"
            );
        }
    }

    #[test]
    fn kitty_keys() {
        let text_too = ALL | TermMode::REPORT_ASSOCIATED_TEXT;
        let cases = [
            (Key::Escape, 0, None, DISAMBIGUATE, "\x1b[27u"),
            (ch("a"), 0, Some("a"), DISAMBIGUATE, "a"),
            (ch("a"), Mods::SHIFT, Some("A"), DISAMBIGUATE, "A"),
            (ch("c"), Mods::CTRL, None, DISAMBIGUATE, "\x1b[99;5u"),
            (ch("x"), Mods::ALT, Some("x"), DISAMBIGUATE, "\x1b[120;3u"),
            (Key::Enter, 0, None, DISAMBIGUATE, "\r"),
            (Key::Enter, Mods::SHIFT, None, DISAMBIGUATE, "\x1b[13;2u"),
            (Key::Up, 0, None, DISAMBIGUATE, "\x1b[A"),
            (ch("a"), 0, Some("a"), ALL, "\x1b[97u"),
            (ch("a"), Mods::SHIFT, Some("A"), ALL, "\x1b[97;2u"),
            (Key::Enter, 0, None, ALL, "\x1b[13u"),
            (Key::Backspace, 0, None, ALL, "\x1b[127u"),
            (ch("a"), Mods::SHIFT, Some("A"), text_too, "\x1b[97;2;65u"),
            (ch("a"), 0, Some("a"), text_too, "\x1b[97;1;97u"),
            (Key::F(13), 0, None, DISAMBIGUATE, "\x1b[57376u"),
            (Key::F(13), 0, None, NONE, "\x1b[25~"),
            (Key::F(3), Mods::CTRL, None, DISAMBIGUATE, "\x1b[13;5~"),
            (Key::F(3), Mods::CTRL, None, NONE, "\x1b[1;5R"),
            (Key::F(30), 0, None, DISAMBIGUATE, "\x1b[57393u"),
        ];
        for (k, mods, text, mode, want) in cases {
            assert_eq!(
                key(k.clone(), mods, text, mode),
                want,
                "{k:?} {mods} {mode:?}"
            );
        }
    }

    /// A press, repeat and release of `k`, all with `text`.
    fn press_repeat_release(
        k: Key,
        mods: u8,
        text: Option<&str>,
        alternates: (Option<char>, Option<char>),
        mode: TermMode,
    ) -> [String; 3] {
        [KeyKind::Press, KeyKind::Repeat, KeyKind::Release].map(|kind| {
            let event = InputEvent::Key {
                key: k.clone(),
                mods: Mods(mods),
                text: text.map(Into::into),
                kind,
                shifted_key: alternates.0,
                base_layout_key: alternates.1,
            };
            String::from_utf8(encode(&event, mode)).unwrap()
        })
    }

    #[test]
    fn event_types_and_alternate_keys() {
        const EVENTS: TermMode = TermMode::REPORT_EVENT_TYPES;
        const ALT_KEYS: TermMode = TermMode::REPORT_ALTERNATE_KEYS;
        let d_events = DISAMBIGUATE.union(EVENTS);
        let all_events = ALL.union(EVENTS);
        let none = (None, None);
        let cases = [
            // Without event types, repeats are presses and releases nothing.
            (ch("a"), 0, Some("a"), none, NONE, ["a", "a", ""]),
            (Key::Up, 0, None, none, ALL, ["\x1b[A", "\x1b[A", ""]),
            (
                ch("a"),
                0,
                Some("a"),
                none,
                ALL,
                ["\x1b[97u", "\x1b[97u", ""],
            ),
            // Text keys type their text; their releases are escape codes.
            (
                ch("a"),
                0,
                Some("a"),
                none,
                EVENTS,
                ["a", "a", "\x1b[97;1:3u"],
            ),
            (
                ch("a"),
                Mods::SHIFT,
                Some("A"),
                ('A'.into(), None),
                d_events,
                ["A", "A", "\x1b[97;2:3u"],
            ),
            (
                Key::Escape,
                0,
                None,
                none,
                EVENTS,
                ["\x1b", "\x1b", "\x1b[27;1:3u"],
            ),
            (
                Key::Escape,
                0,
                None,
                none,
                d_events,
                ["\x1b[27u", "\x1b[27;1:2u", "\x1b[27;1:3u"],
            ),
            (
                ch("c"),
                Mods::CTRL,
                None,
                none,
                d_events,
                ["\x1b[99;5u", "\x1b[99;5:2u", "\x1b[99;5:3u"],
            ),
            // Functional keys leave out `1;1` and SS3 only on a press.
            (
                Key::Up,
                0,
                None,
                none,
                EVENTS | TermMode::APP_CURSOR,
                ["\x1bOA", "\x1b[1;1:2A", "\x1b[1;1:3A"],
            ),
            (
                Key::Delete,
                Mods::SHIFT,
                None,
                none,
                EVENTS,
                ["\x1b[3;2~", "\x1b[3;2:2~", "\x1b[3;2:3~"],
            ),
            (
                Key::F(1),
                0,
                None,
                none,
                EVENTS,
                ["\x1bOP", "\x1b[1;1:2P", "\x1b[1;1:3P"],
            ),
            (
                Key::F(3),
                0,
                None,
                none,
                EVENTS,
                ["\x1b[13~", "\x1b[13;1:2~", "\x1b[13;1:3~"],
            ),
            (
                Key::F(13),
                0,
                None,
                none,
                EVENTS,
                ["\x1b[57376u", "\x1b[57376;1:2u", "\x1b[57376;1:3u"],
            ),
            // Repeats typing nothing carry their event type.
            (
                ch("c"),
                Mods::CTRL,
                None,
                none,
                EVENTS,
                ["\x03", "\x1b[99;5:2u", "\x1b[99;5:3u"],
            ),
            (
                ch("a"),
                0,
                None,
                none,
                EVENTS,
                ["a", "\x1b[97;1:2u", "\x1b[97;1:3u"],
            ),
            // Unmodified Enter, Tab and Backspace release only when all keys
            // are codes.
            (Key::Enter, 0, None, none, d_events, ["\r", "\r", ""]),
            (
                Key::Enter,
                Mods::SHIFT,
                None,
                none,
                d_events,
                ["\x1b[13;2u", "\x1b[13;2:2u", "\x1b[13;2:3u"],
            ),
            (Key::Tab, 0, None, none, EVENTS, ["\t", "\t", ""]),
            (
                Key::Backspace,
                0,
                None,
                none,
                all_events,
                ["\x1b[127u", "\x1b[127;1:2u", "\x1b[127;1:3u"],
            ),
            // Releases carry no text.
            (
                ch("a"),
                0,
                Some("a"),
                none,
                all_events | TermMode::REPORT_ASSOCIATED_TEXT,
                ["\x1b[97;1;97u", "\x1b[97;1:2;97u", "\x1b[97;1:3u"],
            ),
            // Alternate keys: shifted only with Shift, base alone after `::`,
            // neither when equal to the key, nor on text or functional keys.
            (
                ch("a"),
                Mods::SHIFT,
                Some("A"),
                ('A'.into(), 'q'.into()),
                all_events | ALT_KEYS,
                [
                    "\x1b[97:65:113;2u",
                    "\x1b[97:65:113;2:2u",
                    "\x1b[97:65:113;2:3u",
                ],
            ),
            (
                ch("a"),
                0,
                Some("a"),
                ('A'.into(), 'a'.into()),
                ALL | ALT_KEYS,
                ["\x1b[97u", "\x1b[97u", ""],
            ),
            (
                ch("с"),
                Mods::CTRL,
                None,
                ('С'.into(), 'c'.into()),
                d_events | ALT_KEYS,
                [
                    "\x1b[1089::99;5u",
                    "\x1b[1089::99;5:2u",
                    "\x1b[1089::99;5:3u",
                ],
            ),
            (
                ch("a"),
                Mods::SHIFT,
                Some("A"),
                ('A'.into(), None),
                DISAMBIGUATE | ALT_KEYS,
                ["A", "A", ""],
            ),
            (
                Key::F(13),
                0,
                None,
                ('A'.into(), 'a'.into()),
                DISAMBIGUATE | ALT_KEYS,
                ["\x1b[57376u", "\x1b[57376u", ""],
            ),
            // A key of another layout controls like its US key.
            (
                ch("с"),
                Mods::CTRL,
                None,
                (None, 'c'.into()),
                NONE,
                ["\x03", "\x03", ""],
            ),
        ];
        for (k, mods, text, alternates, mode, want) in cases {
            assert_eq!(
                press_repeat_release(k.clone(), mods, text, alternates, mode),
                want,
                "{k:?} {mods} {alternates:?} {mode:?}"
            );
        }
    }

    #[test]
    fn ime_commit_is_typed_once_as_is() {
        let ime = InputEvent::ImeCommit {
            text: "日本\n\x1b".into(),
        };
        for mode in [NONE, TermMode::BRACKETED_PASTE, ALL] {
            assert_eq!(encode(&ime, mode), "日本\n\x1b".as_bytes());
        }
    }

    #[test]
    fn a_command_is_one_line_of_input() {
        let run = |mode| String::from_utf8(command("a\n\tb", mode)).unwrap();
        assert_eq!(run(NONE), "a\x16\n\x16\tb\r");
        let pasted = "\x1b[200~a\n\tb\x1b[201~\r";
        assert_eq!(run(TermMode::BRACKETED_PASTE), pasted);
    }

    #[test]
    fn paste_and_focus() {
        let paste = |text: &str, mode| {
            String::from_utf8(encode(&InputEvent::Paste(text.into()), mode)).unwrap()
        };
        assert_eq!(paste("a\nb\r\nc", NONE), "a\rb\rc");
        assert_eq!(
            paste("x\x1b[201~y", TermMode::BRACKETED_PASTE),
            "\x1b[200~x[201~y\x1b[201~"
        );
        assert!(encode(&InputEvent::Focus(true), NONE).is_empty());
        assert_eq!(
            encode(&InputEvent::Focus(true), TermMode::FOCUS_IN_OUT),
            b"\x1b[I"
        );
        assert_eq!(
            encode(&InputEvent::Focus(false), TermMode::FOCUS_IN_OUT),
            b"\x1b[O"
        );
    }

    #[test]
    fn mouse_reports() {
        let mouse = |button, kind, mods: u8, mode| {
            encode(
                &InputEvent::Mouse {
                    col: 4,
                    row: 9,
                    button,
                    kind,
                    mods: Mods(mods),
                },
                mode,
            )
        };
        let click = TermMode::MOUSE_REPORT_CLICK;
        let sgr = click | TermMode::SGR_MOUSE;
        use Button::*;
        use MouseKind::*;
        assert!(mouse(Left, Press, 0, NONE).is_empty());
        assert_eq!(mouse(Left, Press, 0, click), b"\x1b[M\x20\x25\x2a");
        assert_eq!(mouse(Right, Release, 0, click), b"\x1b[M\x23\x25\x2a");
        assert_eq!(mouse(Left, Press, Mods::CTRL, sgr), b"\x1b[<16;5;10M");
        assert_eq!(mouse(Left, Release, 0, sgr), b"\x1b[<0;5;10m");
        assert_eq!(mouse(WheelDown, Press, 0, sgr), b"\x1b[<65;5;10M");
        assert!(mouse(Left, Motion, 0, sgr).is_empty());
        let drag = sgr | TermMode::MOUSE_DRAG;
        assert_eq!(mouse(Left, Motion, 0, drag), b"\x1b[<32;5;10M");
        assert!(mouse(None, Motion, 0, drag).is_empty());
        let motion = sgr | TermMode::MOUSE_MOTION;
        assert_eq!(mouse(None, Motion, 0, motion), b"\x1b[<35;5;10M");
        let alt_scroll = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(mouse(WheelUp, Press, 0, alt_scroll), b"\x1b[A");
        assert!(mouse(WheelUp, Press, 0, TermMode::ALTERNATE_SCROLL).is_empty());
    }
}
