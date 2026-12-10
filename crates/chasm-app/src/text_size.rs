//! The app's text size: `ui.text_size` from the config file, moved from
//! by ⌘= and ⌘- a pixel at a time, and back to it by ⌘0. How far it was
//! moved is remembered under the `text_size_offset` key of the
//! `Workspace` topic's `display` blob, which every profile shares, so a
//! changed `ui.text_size` moves the gestures' size with it and a profile
//! switch leaves it alone.
//!
//! The size scales the whole UI, terminals excepted, like a browser's
//! zoom: [`TextSize::scale`] is the text zoom of `chasm_ui::theme`, which sets the
//! window's rem the design tokens are in.
//!
//! Terminals have a size of their own, [`TerminalSize`]: `terminal.font_size`
//! moved by the same keys while a terminal has focus, and kept under the
//! `terminal_size_offset` key beside the other.

use chasm_config::{TerminalFont, Ui};
use serde_json::{Map, Value};

const KEY: &str = "text_size_offset";
const TERMINAL_KEY: &str = "terminal_size_offset";

/// The configured size and the gestures' offset from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSize {
    /// `ui.text_size`.
    pub base: u8,
    /// Pixels added by ⌘= and taken by ⌘-.
    pub offset: i8,
}

impl Default for TextSize {
    fn default() -> Self {
        Self {
            base: Ui::DEFAULT_TEXT_SIZE,
            offset: 0,
        }
    }
}

impl TextSize {
    /// The size shown, kept within what the layout supports.
    pub fn size(self) -> u8 {
        let size = i16::from(self.base) + i16::from(self.offset);
        size.clamp(Ui::MIN_TEXT_SIZE.into(), Ui::MAX_TEXT_SIZE.into()) as u8
    }

    /// The size relative to the design's.
    pub fn scale(self) -> f32 {
        f32::from(self.size()) / f32::from(Ui::DEFAULT_TEXT_SIZE)
    }

    /// The size as a percentage of the design's, rounded.
    pub fn percent(self) -> u32 {
        (self.scale() * 100.).round() as u32
    }

    /// One step larger (`up`) or smaller, measured from the size shown,
    /// so a step back from a limit is never lost; `None` at the limit.
    pub fn step(self, up: bool) -> Option<Self> {
        let size = self.size();
        let next = if up {
            size.checked_add(1).filter(|&s| s <= Ui::MAX_TEXT_SIZE)?
        } else {
            size.checked_sub(1).filter(|&s| s >= Ui::MIN_TEXT_SIZE)?
        };
        Some(Self {
            offset: (i16::from(next) - i16::from(self.base)) as i8,
            ..self
        })
    }

    /// Back at `ui.text_size`.
    pub fn reset(self) -> Self {
        Self { offset: 0, ..self }
    }
}

/// The terminal's configured size and the gestures' offset from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerminalSize {
    /// `terminal.font_size`.
    pub base: f32,
    /// Points added by ⌘= and taken by ⌘- over a terminal.
    pub offset: i8,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self {
            base: TerminalFont::DEFAULT_SIZE,
            offset: 0,
        }
    }
}

impl TerminalSize {
    /// The size shown in points, kept within what the font supports.
    pub fn size(self) -> f32 {
        (self.base + f32::from(self.offset)).clamp(TerminalFont::MIN_SIZE, TerminalFont::MAX_SIZE)
    }

    /// One point larger (`up`) or smaller, measured from the size shown,
    /// so a step back from a limit is never lost; `None` at the limit.
    pub fn step(self, up: bool) -> Option<Self> {
        let size = self.size();
        let next = if up { size + 1. } else { size - 1. };
        let next = next.clamp(TerminalFont::MIN_SIZE, TerminalFont::MAX_SIZE);
        if next == size {
            return None;
        }
        let offset = (next - self.base).round().clamp(-127., 127.) as i8;
        Some(Self { offset, ..self })
    }

    /// Back at `terminal.font_size`.
    pub fn reset(self) -> Self {
        Self { offset: 0, ..self }
    }
}

fn read(key: &str, blob: Option<&str>) -> i8 {
    blob.and_then(|b| serde_json::from_str::<Value>(b).ok())
        .and_then(|v| v.get(key)?.as_i64())
        .and_then(|n| i8::try_from(n).ok())
        .unwrap_or(0)
}

fn write(key: &str, offset: i8, blob: Option<&str>) -> Option<String> {
    let mut root = match blob {
        None => Map::new(),
        Some(b) => match serde_json::from_str::<Value>(b).ok()? {
            Value::Object(root) => root,
            _ => return None,
        },
    };
    if offset == 0 {
        root.remove(key);
    } else {
        root.insert(key.into(), offset.into());
    }
    Some(Value::Object(root).to_string())
}

/// The text size offset kept in a blob; 0 when it has none or isn't
/// readable.
pub fn parse(blob: Option<&str>) -> i8 {
    read(KEY, blob)
}

/// `blob` with `offset` in it, none for 0, and the rest kept; `None` if
/// `blob` isn't a JSON object, which it would lose.
pub fn patch(offset: i8, blob: Option<&str>) -> Option<String> {
    write(KEY, offset, blob)
}

/// The terminal size offset kept in a blob; 0 when it has none or isn't
/// readable.
pub fn parse_terminal(blob: Option<&str>) -> i8 {
    read(TERMINAL_KEY, blob)
}

/// [`patch`] for the terminal size offset.
pub fn patch_terminal(offset: i8, blob: Option<&str>) -> Option<String> {
    write(TERMINAL_KEY, offset, blob)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(base: u8, offset: i8) -> TextSize {
        TextSize { base, offset }
    }

    #[test]
    fn the_default_is_the_design_size() {
        let t = TextSize::default();
        assert_eq!((t.size(), t.percent(), t.scale()), (14, 100, 1.));
    }

    #[test]
    fn steps_a_pixel_at_a_time_within_the_limits() {
        let mut t = TextSize::default();
        let mut sizes = vec![t.size()];
        while let Some(next) = t.step(true) {
            t = next;
            sizes.push(t.size());
        }
        assert_eq!(sizes, (14..=22).collect::<Vec<_>>());
        assert_eq!((t.offset, t.percent()), (8, 157));
        while let Some(next) = t.step(false) {
            t = next;
        }
        assert_eq!((t.size(), t.offset, t.percent()), (11, -3, 79));
        assert_eq!(t.reset(), TextSize::default());
    }

    #[test]
    fn steps_from_the_size_shown_when_the_base_moved() {
        // ⌘= five times at 14, then the file says 20: 25 shows as 22.
        let t = size(20, 5);
        assert_eq!(t.size(), 22);
        assert_eq!(t.step(true), None);
        // One step down is visible at once.
        assert_eq!(t.step(false), Some(size(20, 1)));
        assert_eq!(t.reset().size(), 20);
        assert_eq!(size(11, -20).step(true), Some(size(11, 1)));
    }

    #[test]
    fn the_offset_round_trips_beside_the_rest_of_the_blob() {
        let blob = patch(3, None).unwrap();
        assert_eq!(parse(Some(&blob)), 3);

        let other = r#"{"v":3,"focus":{"folded":["a"]}}"#;
        let blob = patch(-2, Some(other)).unwrap();
        let v: Value = serde_json::from_str(&blob).unwrap();
        assert_eq!(v["v"], 3);
        assert_eq!(v["focus"]["folded"], serde_json::json!(["a"]));
        assert_eq!(parse(Some(&blob)), -2);

        // 0 is no key at all.
        let blob = patch(0, Some(&blob)).unwrap();
        assert!(!blob.contains(KEY), "{blob}");
        assert_eq!(parse(Some(&blob)), 0);
    }

    #[test]
    fn leaves_what_it_cant_read() {
        assert_eq!(parse(None), 0);
        assert_eq!(parse(Some("not json")), 0);
        assert_eq!(parse(Some(r#"{"text_size_offset":"big"}"#)), 0);
        assert_eq!(parse(Some(r#"{"text_size_offset":300}"#)), 0);
        assert_eq!(patch(1, Some("not json")), None);
        assert_eq!(patch(1, Some("[1]")), None);
    }

    #[test]
    fn the_terminal_size_steps_a_point_within_the_limits() {
        let t = TerminalSize::default();
        assert_eq!(t.size(), 12.);
        assert_eq!(t.step(true).map(|t| (t.size(), t.offset)), Some((13., 1)));
        let mut t = t;
        while let Some(next) = t.step(false) {
            t = next;
        }
        assert_eq!(t.size(), TerminalFont::MIN_SIZE);
        assert_eq!(t.step(false), None);
        assert_eq!(t.reset(), TerminalSize::default());
        // A step from a limit's overshoot is visible at once.
        let over = TerminalSize {
            base: 70.,
            offset: 10,
        };
        assert_eq!(over.size(), TerminalFont::MAX_SIZE);
        assert_eq!(over.step(true), None);
        assert_eq!(over.step(false).map(TerminalSize::size), Some(71.));
    }

    #[test]
    fn the_two_offsets_are_kept_apart() {
        let blob = patch(2, Some(&patch_terminal(-3, None).unwrap())).unwrap();
        assert_eq!((parse(Some(&blob)), parse_terminal(Some(&blob))), (2, -3));
        let blob = patch_terminal(0, Some(&blob)).unwrap();
        assert_eq!((parse(Some(&blob)), parse_terminal(Some(&blob))), (2, 0));
        assert!(!blob.contains(TERMINAL_KEY));
    }
}
