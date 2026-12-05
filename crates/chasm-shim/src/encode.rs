//! Turns client [`InputEvent`]s into the bytes the program on the PTY
//! expects, according to the modes it has set: cursor key mode, bracketed
//! paste, focus and mouse reporting, and kitty keyboard flags.
//!
//! Keys are always presses: the shim doesn't acknowledge
//! `Features::KEY_EVENTS`, so clients send no release or repeat, and
//! kitty's event-type and alternate-key flags add nothing.

use alacritty_terminal::term::TermMode;
use chasm_shim_protocol::{Button, InputEvent, Key, Mods, MouseKind};

const CSI: &str = "\x1b[";

/// The bytes for `event`, empty when the program asked for none of it.
/// `Theme` is not input and encodes to nothing, nor does `ImeCommit`, which
/// the shim refuses unless it acknowledged `Features::IME_COMMIT`.
pub fn encode(event: &InputEvent, mode: TermMode) -> Vec<u8> {
    match event {
        InputEvent::Key {
            key, mods, text, ..
        } => key_bytes(key, *mods, text.as_deref(), mode),
        InputEvent::Mouse {
            col,
            row,
            button,
            kind,
            mods,
        } => mouse(*col, *row, *button, *kind, *mods, mode),
        InputEvent::Paste(text) => paste(text, mode),
        InputEvent::Focus(focused) if mode.contains(TermMode::FOCUS_IN_OUT) => {
            if *focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec()
        }
        InputEvent::Focus(_) | InputEvent::Theme { .. } | InputEvent::ImeCommit { .. } => {
            Vec::new()
        }
    }
}

/// The xterm modifier parameter: 1 plus the modifier bits, which `Mods`
/// lays out in xterm's order.
fn param(mods: Mods) -> u8 {
    1 + (mods.0 & 0xf)
}

fn has(mods: Mods, bit: u8) -> bool {
    mods.0 & bit != 0
}

fn key_bytes(key: &Key, mods: Mods, text: Option<&str>, mode: TermMode) -> Vec<u8> {
    let kitty =
        mode.intersects(TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC);
    let report_all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let m = param(mods);
    let alt = has(mods, Mods::ALT);
    let ctrl = has(mods, Mods::CTRL);
    // A CSI with an optional modifier parameter: `CSI n ; m final`.
    let csi = |n: &str, last: char| -> Vec<u8> {
        match (n, m) {
            ("1", 1) => format!("{CSI}{last}"),
            (n, 1) => format!("{CSI}{n}{last}"),
            (n, m) => format!("{CSI}{n};{m}{last}"),
        }
        .into_bytes()
    };
    // Cursor keys and F1-F4: SS3 in application mode or unmodified F keys.
    let ss3_or_csi = |last: char, ss3: bool| -> Vec<u8> {
        if m == 1 && ss3 {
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
        Key::Escape if kitty => csi("27", 'u'),
        Key::Escape => legacy(b"\x1b"),
        Key::Enter | Key::Tab | Key::Backspace if report_all || (kitty && m != 1) => {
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
            if report_all || (kitty && modified) {
                kitty_char(c, m, text, mode)
            } else if ctrl {
                match control_byte(c) {
                    Some(b) => legacy(&[b]),
                    None => legacy(text.unwrap_or(c).as_bytes()),
                }
            } else {
                legacy(text.unwrap_or(c).as_bytes())
            }
        }
    }
}

/// `CSI code ; m [; text] u` for a character key.
fn kitty_char(c: &str, m: u8, text: Option<&str>, mode: TermMode) -> Vec<u8> {
    let code = c
        .chars()
        .next()
        .map_or(0, |ch| u32::from(ch.to_ascii_lowercase()));
    let mut out = format!("{CSI}{code}");
    let text = text.filter(|t| {
        mode.contains(TermMode::REPORT_ASSOCIATED_TEXT) && t.chars().all(|ch| !ch.is_control())
    });
    if m != 1 || text.is_some() {
        out.push_str(&format!(";{m}"));
    }
    if let Some(text) = text {
        let cps: Vec<String> = text.chars().map(|ch| u32::from(ch).to_string()).collect();
        out.push_str(&format!(";{}", cps.join(":")));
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

/// The C0 byte Ctrl turns a key into, if any.
fn control_byte(c: &str) -> Option<u8> {
    let mut chars = c.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return None;
    };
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
