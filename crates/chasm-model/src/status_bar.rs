//! A status bar item as a picture: what one of the user's programs prints,
//! one line of JSON for each change, read into the pieces the app draws.
//!
//! [`read`] takes a line as a person or an agent writes it and forgives
//! what it can: a piece it doesn't know, or an attribute of the wrong
//! kind, is left out with a warning that says where and why, and the rest
//! is still a picture. Only a line that holds no picture at all fails.
//!
//! ```json
//! {"bar": [{"dot": "green"}, "cachy", {"graph": [12, 30, 81], "max": 100}, "81%"],
//!  "card": ["Up since 09:10", {"text": "Sleep", "id": "sleep"}],
//!  "values": {"cpu": 81}}
//! ```
//!
//! Lengths are points at the app's default text size, and grow with it.
//! `None` leaves a measure to the app, which knows what suits the bar and
//! a card.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The longest line read, in bytes.
pub const MAX_LINE: usize = 256 * 1024;
/// The longest SVG read, given as text or in a file, in bytes.
pub const MAX_SVG: usize = 64 * 1024;
/// The most bytes of SVG in one picture, its files' included.
pub const MAX_SVG_TOTAL: usize = 512 * 1024;
/// The most pieces in a picture, those inside others included.
pub const MAX_PIECES: usize = 400;
/// How deep rows, columns and stacks nest.
pub const MAX_DEPTH: usize = 8;
/// The most points a graph has; the newest are kept.
pub const MAX_POINTS: usize = 1000;
/// The most cells one piece has.
pub const MAX_CELLS: usize = 2000;
/// The longest text of one piece, in characters.
pub const MAX_TEXT: usize = 2000;
/// The most values one picture gives.
pub const MAX_VALUES: usize = 64;
/// The most warnings one line gets.
const MAX_WARNINGS: usize = 20;

/// The icons an item can name: Chasm's own that mean something outside it.
/// A name stays once it is here, as items name it.
pub const ICONS: &[&str] = &[
    "agent",
    "agy",
    "alarm",
    "archive",
    "battery",
    "bell",
    "bolt",
    "book",
    "box",
    "brain",
    "branch",
    "calendar",
    "check",
    "checks-failing",
    "checks-passing",
    "checks-pending",
    "circle",
    "claude",
    "clock",
    "cloud",
    "codex",
    "cpu",
    "database",
    "diamond",
    "disk",
    "doc",
    "download",
    "file",
    "flask",
    "folder",
    "fork",
    "gauge",
    "globe",
    "home",
    "image",
    "info",
    "issue",
    "lock",
    "loop",
    "memory",
    "messages",
    "moon",
    "music",
    "network",
    "opencode",
    "paperclip",
    "pause",
    "pencil",
    "pi",
    "play",
    "plus",
    "pr",
    "process",
    "refresh",
    "repo",
    "rocket",
    "search",
    "server",
    "shield",
    "shield-x",
    "sliders",
    "square",
    "sun",
    "table",
    "target",
    "terminal",
    "thermometer",
    "trash",
    "update",
    "upload",
    "video",
    "warn",
    "x",
];

/// Where the user is, as an item that asks for it is told. What there isn't
/// is `None`, written as `null`: `worktree` and `branch` in a folder that is
/// no git repository, Home included; `branch` with a detached HEAD; and all
/// of them while no project is selected.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Focus {
    /// The project's name, as Chasm shows it.
    pub project: Option<String>,
    /// The project's folder: a repository's main worktree.
    pub path: Option<String>,
    /// The worktree's folder, which is `path` in the main worktree.
    pub worktree: Option<String>,
    pub branch: Option<String>,
}

/// An item as it should look now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    /// Side by side in the bar. Empty while the item has nothing to say,
    /// which leaves no trace of it there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bar: Vec<Piece>,
    /// Below each other in the card shown on hover; no card when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub card: Vec<Piece>,
    /// What the item knows, for agents and scripts: numbers, texts and
    /// booleans by name. Nothing draws them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, Value>,
}

/// One thing drawn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    pub shape: Shape,
    /// What paints it; the shape's own quiet grey without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Paint>,
    /// What the program is told when it is clicked. A piece without one
    /// isn't clickable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What a screen reader says for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// It fades out and in again once in so many seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulse: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bold: bool,
        /// Its height in points.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f32>,
        /// The least room it takes, so what follows stays put as it
        /// changes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        /// Where it sits in `width`.
        #[serde(default, skip_serializing_if = "Align::is_start")]
        align: Align,
    },
    /// A shape in one colour, the bar's icon grey by default.
    Icon {
        icon: Art,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f32>,
        /// Its own colours, toned down, in place of one colour.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        original: bool,
        /// It turns once in so many seconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spin: Option<f32>,
    },
    /// SVG text in its own colours. `var(--green)` in it, and so on for
    /// every [`ThemeColor`], is that colour of the theme.
    Svg {
        svg: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f32>,
    },
    /// A light: a filled circle.
    Dot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f32>,
    },
    Graph {
        /// Oldest first; `None` is a gap.
        points: Vec<Option<f32>>,
        #[serde(default, skip_serializing_if = "GraphStyle::is_area")]
        style: GraphStyle,
        /// The value at the bottom: 0 without one, or the lowest point
        /// where that is below 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f32>,
        /// The value at the top: the highest point without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f32>,
    },
    /// A bar filled from the left by `value`, 0 to 1.
    Meter {
        value: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f32>,
    },
    /// A circle's edge filled clockwise from the top by `value`, 0 to 1.
    Ring {
        value: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f32>,
    },
    /// Small squares in `rows` lines, filled line by line; `None` leaves
    /// its place empty.
    Cells {
        cells: Vec<Option<Color>>,
        rows: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gap: Option<f32>,
        /// The radius of a cell's corners.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        round: Option<f32>,
    },
    /// Side by side, on one middle line.
    Row {
        pieces: Vec<Piece>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gap: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        /// Pushed apart to both ends of `width`, or of the card.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        spread: bool,
    },
    /// Below each other.
    Column {
        pieces: Vec<Piece>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gap: Option<f32>,
    },
    /// Over each other: the first decides the size, the others are centred
    /// on it.
    Stack { pieces: Vec<Piece> },
}

/// What an icon's shape is taken from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Art {
    /// One of [`ICONS`].
    Named { name: String },
    /// SVG text.
    Drawn { svg: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GraphStyle {
    /// A line over a faint fill.
    #[default]
    Area,
    Line,
    Bars,
}

impl GraphStyle {
    fn is_area(&self) -> bool {
        *self == Self::Area
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

impl Align {
    fn is_start(&self) -> bool {
        *self == Self::Start
    }
}

/// One colour, or a gradient from the top down to `to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paint {
    pub color: Color,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Color>,
}

impl From<Color> for Paint {
    fn from(color: Color) -> Self {
        Self { color, to: None }
    }
}

/// A colour of the theme by name, or the item's own, at a strength: the
/// text `green`, `accent/40` or `#ff8800`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color {
    pub hue: Hue,
    /// 100 is solid, 0 invisible.
    pub percent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Theme(ThemeColor),
    /// `0xRRGGBB`, the same in every theme.
    Own(u32),
}

/// The theme's colours an item can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeColor {
    /// The bar itself, for cutting shapes out.
    Background,
    Text,
    /// Secondary text, which the bar's own figures are in.
    Text2,
    /// The bar's icons and meters.
    Muted,
    Faint,
    /// What lies behind a meter.
    Wash,
    Accent,
    Green,
    /// Nearly full, or waiting for the user.
    Orange,
    /// Full, or failed.
    Red,
    Purple,
    /// Claude's own.
    Claude,
}

impl ThemeColor {
    pub const ALL: [Self; 12] = [
        Self::Background,
        Self::Text,
        Self::Text2,
        Self::Muted,
        Self::Faint,
        Self::Wash,
        Self::Accent,
        Self::Green,
        Self::Orange,
        Self::Red,
        Self::Purple,
        Self::Claude,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Text => "text",
            Self::Text2 => "text2",
            Self::Muted => "muted",
            Self::Faint => "faint",
            Self::Wash => "wash",
            Self::Accent => "accent",
            Self::Green => "green",
            Self::Orange => "orange",
            Self::Red => "red",
            Self::Purple => "purple",
            Self::Claude => "claude",
        }
    }
}

impl From<ThemeColor> for Color {
    fn from(color: ThemeColor) -> Self {
        Self {
            hue: Hue::Theme(color),
            percent: 100,
        }
    }
}

impl std::str::FromStr for Color {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (name, percent) = match text.split_once('/') {
            Some((name, strength)) => match strength.parse::<u8>() {
                Ok(percent @ 0..=100) => (name, percent),
                _ => {
                    return Err(format!(
                        "{text:?}: a colour's strength goes from 0 to 100, as in \"{name}/40\""
                    ));
                }
            },
            None => (text, 100),
        };
        let hue = if let Some(hex) = name.strip_prefix('#') {
            Hue::Own(
                hex_color(hex).ok_or_else(|| {
                    format!("{text:?} isn't a colour; write \"#f80\" or \"#ff8800\"")
                })?,
            )
        } else {
            let known = ThemeColor::ALL.into_iter().find(|c| c.name() == name);
            Hue::Theme(known.ok_or_else(|| {
                let names = ThemeColor::ALL.map(ThemeColor::name).join(", ");
                format!("no colour called {name:?}; there are {names}, and your own as \"#ff8800\"")
            })?)
        };
        Ok(Self { hue, percent })
    }
}

fn hex_color(hex: &str) -> Option<u32> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        3 => {
            let twice = |shift: u32| ((value >> shift) & 15) * 17;
            Some((twice(8) << 16) | (twice(4) << 8) | twice(0))
        }
        6 => Some(value),
        _ => None,
    }
}

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Color> for String {
    fn from(color: Color) -> Self {
        color.to_string()
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.hue {
            Hue::Theme(color) => f.write_str(color.name())?,
            Hue::Own(rgb) => write!(f, "#{rgb:06x}")?,
        }
        match self.percent {
            100 => Ok(()),
            percent => write!(f, "/{percent}"),
        }
    }
}

/// What pieces say, for a screen reader or a list in a terminal: a piece's
/// label, else its text and that of the pieces in it.
pub fn words(pieces: &[Piece]) -> String {
    fn gather(pieces: &[Piece], out: &mut Vec<String>) {
        for piece in pieces {
            if let Some(label) = &piece.label {
                out.push(label.clone());
                continue;
            }
            match &piece.shape {
                Shape::Text { text, .. } => out.push(text.clone()),
                Shape::Row { pieces, .. }
                | Shape::Column { pieces, .. }
                | Shape::Stack { pieces } => gather(pieces, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    gather(pieces, &mut out);
    out.retain(|text| !text.trim().is_empty());
    out.join(" ")
}

/// What [`read`] made of a line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub picture: Picture,
    /// The line has a `focus`.
    pub focus: Option<Asked>,
    /// What was left out or bent into shape, each saying where, for whoever
    /// writes the program.
    pub warnings: Vec<String>,
}

/// How a line asks to be told the [`Focus`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    /// `true`: it doesn't say which its picture is about.
    Plainly,
    /// A focus the program was told: its picture is about that one.
    About(Focus),
}

/// Reads the text of an SVG file a line names, relative to its program. The
/// error says why it can't.
pub type ReadFile<'a> = &'a dyn Fn(&str) -> Result<String, String>;

/// The picture in a line a program printed. The error says why it holds
/// none, for whoever writes the program.
pub fn read(line: &str, file: ReadFile) -> Result<Reading, String> {
    if line.len() > MAX_LINE {
        return Err(format!(
            "the line is over {} KB, the most it can be",
            MAX_LINE / 1024
        ));
    }
    let value: Value = serde_json::from_str(line).map_err(|e| {
        let start: String = line.chars().take(60).collect();
        let more = if start.len() < line.len() { "…" } else { "" };
        format!("not a line of JSON ({e}): {start}{more}")
    })?;
    let example = r#"such as {"bar": ["81%"]}"#;
    let Value::Object(top) = value else {
        return Err(format!("the line must be an object, {example}"));
    };
    let Some(bar) = top.get("bar") else {
        return Err(format!("the line has no \"bar\", {example}"));
    };
    let mut reader = Reader {
        file,
        warnings: Vec::new(),
        pieces: 0,
        svg: 0,
    };
    let mut picture = Picture {
        bar: reader.pieces(bar, "bar", 0),
        ..Picture::default()
    };
    let mut focus = None;
    for (key, value) in &top {
        match key.as_str() {
            "bar" => {}
            "focus" => focus = reader.focus(value),
            "card" => picture.card = reader.pieces(value, "card", 0),
            "values" => picture.values = reader.values(value),
            other => reader.warn(
                "the line",
                format!(
                    "{other:?} isn't something an item has; it has bar, card, values and focus"
                ),
            ),
        }
    }
    Ok(Reading {
        picture,
        focus,
        warnings: reader.warnings,
    })
}

struct Reader<'a> {
    file: ReadFile<'a>,
    warnings: Vec<String>,
    /// Pieces read so far.
    pieces: usize,
    /// Bytes of SVG read so far.
    svg: usize,
}

/// The attributes any piece takes.
const ANYWHERE: &[&str] = &["color", "id", "label", "pulse"];

/// Each kind of piece and the attributes it takes besides [`ANYWHERE`].
const KINDS: &[(&str, &[&str])] = &[
    ("text", &["bold", "size", "width", "align"]),
    ("icon", &["size", "spin"]),
    ("svg", &["height"]),
    ("dot", &["size"]),
    ("graph", &["style", "min", "max", "width", "height"]),
    ("meter", &["width", "height"]),
    ("ring", &["size"]),
    ("cells", &["rows", "size", "gap", "round"]),
    ("row", &["gap", "width", "spread"]),
    ("column", &["gap"]),
    ("stack", &[]),
];

/// The longest side of anything, in points.
const LONGEST: f32 = 600.;

impl Reader<'_> {
    fn warn(&mut self, at: &str, what: String) {
        if self.warnings.len() < MAX_WARNINGS {
            self.warnings.push(format!("{at}: {what}"));
        }
    }

    fn focus(&mut self, value: &Value) -> Option<Asked> {
        match value {
            Value::Null | Value::Bool(false) => return None,
            Value::Bool(true) => return Some(Asked::Plainly),
            // All its keys, as one left out would be about another place.
            Value::Object(map)
                if ["project", "path", "worktree", "branch"]
                    .iter()
                    .all(|key| map.contains_key(*key)) =>
            {
                if let Ok(focus) = serde_json::from_value(value.clone()) {
                    return Some(Asked::About(focus));
                }
            }
            _ => {}
        }
        let what = "it is true, or the object the program was sent inside \"focus\", unchanged";
        self.warn("focus", what.to_owned());
        None
    }

    /// A list of pieces; one piece alone counts as a list of it.
    fn pieces(&mut self, value: &Value, at: &str, depth: usize) -> Vec<Piece> {
        let list = match value {
            Value::Array(list) => list.as_slice(),
            Value::Null => &[],
            one => std::slice::from_ref(one),
        };
        let mut out = Vec::new();
        for (i, value) in list.iter().enumerate() {
            if value.is_null() {
                continue;
            }
            if self.pieces == MAX_PIECES {
                self.warn(at, format!("an item has at most {MAX_PIECES} pieces"));
                break;
            }
            self.pieces += 1;
            out.extend(self.piece(value, &format!("{at}[{i}]"), depth));
        }
        out
    }

    fn piece(&mut self, value: &Value, at: &str, depth: usize) -> Option<Piece> {
        let map = match value {
            Value::Object(map) => map,
            Value::String(_) | Value::Number(_) => {
                let text = self.text(value, at)?;
                return Some(plain(text));
            }
            _ => {
                self.warn(at, format!("{value} isn't a piece; left out"));
                return None;
            }
        };
        let given = |name: &str| map.get(name).is_some_and(|v| !v.is_null());
        let mut kinds = KINDS.iter().filter(|(kind, _)| given(kind));
        let Some(&(kind, takes)) = kinds.next() else {
            let names: Vec<_> = KINDS.iter().map(|(kind, _)| *kind).collect();
            let keys: Vec<_> = map.keys().map(String::as_str).collect();
            self.warn(
                at,
                format!(
                    "left out, no piece with {}; there are {}",
                    keys.join(", "),
                    names.join(", ")
                ),
            );
            return None;
        };
        if let Some((other, _)) = kinds.next() {
            self.warn(
                at,
                format!("is both {kind} and {other}; read as {kind}. Put them in a row or a stack"),
            );
        }
        for key in map.keys() {
            let key = key.as_str();
            let known = key == kind
                || takes.contains(&key)
                || ANYWHERE.contains(&key)
                || KINDS.iter().any(|(kind, _)| *kind == key);
            if !known {
                let more: Vec<_> = takes.iter().chain(ANYWHERE).copied().collect();
                self.warn(
                    at,
                    format!("{kind} doesn't take {key:?}; it takes {}", more.join(", ")),
                );
            }
        }
        let main = &map[kind];
        // An icon's own colours are asked for as a colour.
        let original = kind == "icon" && map.get("color").is_some_and(|c| c == "original");
        let mut color = match original {
            true => None,
            false => self.paint(map, at),
        };
        let shape = match kind {
            "text" => {
                let text = self.text(main, at)?;
                let align = self.align(map, at).unwrap_or(match numeric(&text) {
                    true => Align::End,
                    false => Align::Start,
                });
                Shape::Text {
                    bold: self.flag(map, "bold", at),
                    size: self.length(map, "size", at),
                    width: self.length(map, "width", at),
                    align,
                    text,
                }
            }
            "icon" => Shape::Icon {
                icon: self.icon(main, at)?,
                size: self.length(map, "size", at),
                original,
                spin: self.seconds(map, "spin", at),
            },
            "svg" => {
                let Some(text) = main.as_str() else {
                    self.warn(at, "svg takes SVG text or the name of a .svg file".into());
                    return None;
                };
                Shape::Svg {
                    svg: match self.svg(text, at)? {
                        Some(svg) => svg,
                        None => {
                            self.warn(at, format!("{text:?} isn't SVG text or a .svg file"));
                            return None;
                        }
                    },
                    height: self.length(map, "height", at),
                }
            }
            "dot" => {
                // Its value is its colour.
                match main {
                    Value::Bool(_) => {}
                    value => color = self.paint_of(value, at).or(color),
                }
                Shape::Dot {
                    size: self.length(map, "size", at),
                }
            }
            "graph" => Shape::Graph {
                points: self.points(main, at)?,
                style: self.graph_style(map, at),
                min: self.number(map, "min", at),
                max: self.number(map, "max", at),
                width: self.length(map, "width", at),
                height: self.length(map, "height", at),
            },
            "meter" => Shape::Meter {
                value: self.share(main, kind, at)?,
                width: self.length(map, "width", at),
                height: self.length(map, "height", at),
            },
            "ring" => Shape::Ring {
                value: self.share(main, kind, at)?,
                size: self.length(map, "size", at),
            },
            "cells" => {
                let cells = self.cells(main, at)?;
                let rows = self.number(map, "rows", at).unwrap_or(1.);
                Shape::Cells {
                    rows: (rows.round() as i64).clamp(1, cells.len().max(1) as i64) as u32,
                    size: self.length(map, "size", at),
                    gap: self.length(map, "gap", at),
                    round: self.length(map, "round", at),
                    cells,
                }
            }
            _ => {
                if depth == MAX_DEPTH {
                    self.warn(at, format!("left out, more than {MAX_DEPTH} levels deep"));
                    return None;
                }
                let pieces = self.pieces(main, &format!("{at}.{kind}"), depth + 1);
                let gap = self.length(map, "gap", at);
                match kind {
                    "row" => Shape::Row {
                        pieces,
                        gap,
                        width: self.length(map, "width", at),
                        spread: self.flag(map, "spread", at),
                    },
                    "column" => Shape::Column { pieces, gap },
                    _ => Shape::Stack { pieces },
                }
            }
        };
        Some(Piece {
            shape,
            color,
            id: self.words(map, "id", at),
            label: self.words(map, "label", at),
            pulse: self.seconds(map, "pulse", at),
        })
    }

    fn text(&mut self, value: &Value, at: &str) -> Option<String> {
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => {
                self.warn(at, format!("{value} isn't text; left out"));
                return None;
            }
        };
        // One line: a line break would leave the bar.
        let mut text = text.replace(['\n', '\r', '\t'], " ");
        if let Some((end, _)) = text.char_indices().nth(MAX_TEXT) {
            self.warn(at, format!("text is cut after {MAX_TEXT} characters"));
            text.truncate(end);
        }
        Some(text)
    }

    /// The text `key` gives, if any and not empty.
    fn words(&mut self, map: &Map<String, Value>, key: &str, at: &str) -> Option<String> {
        match map.get(key)? {
            Value::Null => None,
            value => self.text(value, at).filter(|text| !text.is_empty()),
        }
    }

    fn flag(&mut self, map: &Map<String, Value>, key: &str, at: &str) -> bool {
        match map.get(key) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(on)) => *on,
            Some(other) => {
                self.warn(at, format!("{key} is true or false, not {other}"));
                false
            }
        }
    }

    fn number(&mut self, map: &Map<String, Value>, key: &str, at: &str) -> Option<f32> {
        match map.get(key)? {
            Value::Null => None,
            Value::Number(number) => number.as_f64().map(|n| n as f32),
            other => {
                self.warn(at, format!("{key} is a number, not {other}"));
                None
            }
        }
    }

    fn length(&mut self, map: &Map<String, Value>, key: &str, at: &str) -> Option<f32> {
        self.number(map, key, at).map(|n| n.clamp(0., LONGEST))
    }

    fn seconds(&mut self, map: &Map<String, Value>, key: &str, at: &str) -> Option<f32> {
        // `true` asks for the usual pace.
        if map.get(key).is_some_and(|v| v == true) {
            return Some(2.);
        }
        if map.get(key).is_some_and(|v| v == false) {
            return None;
        }
        self.number(map, key, at)
            .filter(|n| *n > 0.)
            .map(|n| n.clamp(0.5, 3600.))
    }

    /// A share of the whole, 0 to 1.
    fn share(&mut self, value: &Value, kind: &str, at: &str) -> Option<f32> {
        let Some(share) = value.as_f64() else {
            self.warn(at, format!("{kind} is a number from 0 to 1, not {value}"));
            return None;
        };
        if share > 1.0001 {
            self.warn(
                at,
                format!("{kind} goes from 0 to 1, so {value} is drawn full"),
            );
        }
        Some(share.clamp(0., 1.) as f32)
    }

    fn color(&mut self, value: &Value, at: &str) -> Option<Color> {
        let Some(text) = value.as_str() else {
            self.warn(at, format!("{value} isn't a colour"));
            return None;
        };
        match text.parse() {
            Ok(color) => Some(color),
            Err(e) => {
                self.warn(at, e);
                None
            }
        }
    }

    fn paint(&mut self, map: &Map<String, Value>, at: &str) -> Option<Paint> {
        match map.get("color")? {
            Value::Null => None,
            value => self.paint_of(value, at),
        }
    }

    fn paint_of(&mut self, value: &Value, at: &str) -> Option<Paint> {
        match value {
            Value::Array(colors) => {
                if colors.is_empty() || colors.len() > 2 {
                    self.warn(at, "a gradient has two colours, top and bottom".into());
                }
                let color = self.color(colors.first()?, at)?;
                let to = colors.get(1).and_then(|c| self.color(c, at));
                Some(Paint { color, to })
            }
            value => self.color(value, at).map(Paint::from),
        }
    }

    fn align(&mut self, map: &Map<String, Value>, at: &str) -> Option<Align> {
        match map.get("align")? {
            Value::Null => None,
            value => match value.as_str() {
                Some("left") => Some(Align::Start),
                Some("center") => Some(Align::Center),
                Some("right") => Some(Align::End),
                _ => {
                    self.warn(
                        at,
                        format!("align is \"left\", \"center\" or \"right\", not {value}"),
                    );
                    None
                }
            },
        }
    }

    fn graph_style(&mut self, map: &Map<String, Value>, at: &str) -> GraphStyle {
        match map.get("style") {
            None | Some(Value::Null) => GraphStyle::Area,
            Some(value) => match value.as_str() {
                Some("area") => GraphStyle::Area,
                Some("line") => GraphStyle::Line,
                Some("bars") => GraphStyle::Bars,
                _ => {
                    self.warn(
                        at,
                        format!("style is \"area\", \"line\" or \"bars\", not {value}"),
                    );
                    GraphStyle::Area
                }
            },
        }
    }

    fn points(&mut self, value: &Value, at: &str) -> Option<Vec<Option<f32>>> {
        let Value::Array(points) = value else {
            self.warn(at, "graph takes a list of numbers".into());
            return None;
        };
        if points.len() > MAX_POINTS {
            self.warn(at, format!("a graph keeps its newest {MAX_POINTS} points"));
        }
        let newest = &points[points.len().saturating_sub(MAX_POINTS)..];
        if let Some(odd) = newest.iter().find(|p| !p.is_null() && !p.is_number()) {
            self.warn(at, format!("{odd} isn't a number; drawn as a gap"));
        }
        Some(
            newest
                .iter()
                .map(|p| p.as_f64().map(|n| n as f32))
                .collect(),
        )
    }

    fn cells(&mut self, value: &Value, at: &str) -> Option<Vec<Option<Color>>> {
        let Value::Array(cells) = value else {
            self.warn(at, "cells takes a list of colours".into());
            return None;
        };
        if cells.len() > MAX_CELLS {
            self.warn(at, format!("a piece has at most {MAX_CELLS} cells"));
        }
        let mut out = Vec::with_capacity(cells.len().min(MAX_CELLS));
        for cell in cells.iter().take(MAX_CELLS) {
            out.push(match cell {
                Value::Null => None,
                Value::String(text) if text.is_empty() => None,
                value => self.color(value, at),
            });
        }
        Some(out)
    }

    fn icon(&mut self, value: &Value, at: &str) -> Option<Art> {
        let Some(text) = value.as_str() else {
            self.warn(at, "icon takes a name, a .svg file or SVG text".into());
            return None;
        };
        if let Some(svg) = self.svg(text, at)? {
            return Some(Art::Drawn { svg });
        }
        if ICONS.contains(&text) {
            return Some(Art::Named {
                name: text.to_owned(),
            });
        }
        self.warn(
            at,
            format!(
                "no icon called {text:?}; there are {}, or give a .svg file or SVG text",
                ICONS.join(", ")
            ),
        );
        None
    }

    /// The SVG `text` is or names as a file: `Some(None)` if it is neither,
    /// `None` with a warning if it can't be used.
    fn svg(&mut self, text: &str, at: &str) -> Option<Option<String>> {
        let svg = if text.trim_start().starts_with('<') {
            text.to_owned()
        } else if text.to_ascii_lowercase().ends_with(".svg") {
            match (self.file)(text) {
                Ok(svg) => svg,
                Err(e) => {
                    self.warn(at, format!("can't read {text}: {e}"));
                    return None;
                }
            }
        } else {
            return Some(None);
        };
        if svg.len() > MAX_SVG {
            self.warn(
                at,
                format!("the SVG is over {} KB, the most it can be", MAX_SVG / 1024),
            );
            return None;
        }
        if self.svg + svg.len() > MAX_SVG_TOTAL {
            self.warn(
                at,
                format!("an item's SVGs can be {} KB together", MAX_SVG_TOTAL / 1024),
            );
            return None;
        }
        self.svg += svg.len();
        Some(Some(svg))
    }

    fn values(&mut self, value: &Value) -> BTreeMap<String, Value> {
        let Value::Object(map) = value else {
            if !value.is_null() {
                self.warn("values", "gives values by name, as {\"cpu\": 81}".into());
            }
            return BTreeMap::new();
        };
        if map.len() > MAX_VALUES {
            self.warn("values", format!("an item has at most {MAX_VALUES} values"));
        }
        let mut out = BTreeMap::new();
        for (key, value) in map.iter().take(MAX_VALUES) {
            match value {
                Value::Null => {}
                Value::Bool(_) | Value::Number(_) => {
                    out.insert(key.clone(), value.clone());
                }
                Value::String(_) => {
                    if let Some(text) = self.text(value, "values") {
                        out.insert(key.clone(), Value::String(text));
                    }
                }
                _ => self.warn("values", format!("{key} isn't a number, text or boolean")),
            }
        }
        out
    }
}

fn plain(text: String) -> Piece {
    Piece {
        shape: Shape::Text {
            align: match numeric(&text) {
                true => Align::End,
                false => Align::Start,
            },
            text,
            bold: false,
            size: None,
            width: None,
        },
        color: None,
        id: None,
        label: None,
        pulse: None,
    }
}

/// Whether `text` is a figure, which lines up at its right.
fn numeric(text: &str) -> bool {
    text.trim_start_matches(['-', '+', '−', '$', '€', '£'])
        .starts_with(|c: char| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_files(name: &str) -> Result<String, String> {
        Err(format!("no file {name}"))
    }

    fn reading(line: &str) -> Reading {
        read(line, &no_files).unwrap()
    }

    /// The bar of a line that reads without a warning.
    fn bar(line: &str) -> Vec<Piece> {
        let reading = reading(line);
        assert_eq!(reading.warnings, Vec::<String>::new(), "{line}");
        reading.picture.bar
    }

    fn shape(line: &str) -> Shape {
        bar(line).remove(0).shape
    }

    #[test]
    fn a_whole_item_reads() {
        let line = r#"{"bar": [{"dot": "green"}, "cachy", {"graph": [26, null, 81], "max": 100, "color": null}, "81%"],
            "card": [{"text": "Sleep", "id": "sleep"}], "values": {"cpu": 81, "up": true, "os": "linux"}}"#;
        let Reading {
            picture, warnings, ..
        } = reading(line);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(picture.bar.len(), 4);
        assert_eq!(
            picture.bar[0].color,
            Some(Color::from(ThemeColor::Green).into())
        );
        assert_eq!(
            picture.bar[2].shape,
            Shape::Graph {
                points: vec![Some(26.), None, Some(81.)],
                style: GraphStyle::Area,
                min: None,
                max: Some(100.),
                width: None,
                height: None,
            }
        );
        assert_eq!(picture.bar[2].color, None, "null is no colour");
        assert_eq!(picture.card[0].id.as_deref(), Some("sleep"));
        assert_eq!(picture.values["cpu"], 81);
        assert_eq!(words(&picture.bar), "cachy 81%");
    }

    #[test]
    fn a_line_without_a_picture_says_why() {
        for (line, why) in [
            ("connecting…", "not a line of JSON"),
            (r#"{"bar": [NaN]}"#, "not a line of JSON"),
            ("[1]", "must be an object"),
            (r#"{"card": []}"#, "no \"bar\""),
        ] {
            let error = read(line, &no_files).unwrap_err();
            assert!(error.contains(why), "{line}: {error}");
        }
        let long = format!(r#"{{"bar": ["{}"]}}"#, "x".repeat(MAX_LINE));
        assert!(read(&long, &no_files).unwrap_err().contains("KB"));
    }

    #[test]
    fn what_is_wrong_is_left_out_and_the_rest_stays() {
        for (piece, why) in [
            (r#"{"gauge": 3}"#, "no piece with gauge"),
            (r#"{"meter": "x"}"#, "number from 0 to 1"),
            (r#"{"icon": "pengiun"}"#, "no icon called \"pengiun\""),
            (r#"{"icon": "gone.svg"}"#, "can't read gone.svg"),
            (r#"{"svg": "leaf"}"#, "isn't SVG text"),
            ("[1]", "isn't a piece"),
        ] {
            let reading = reading(&format!(r#"{{"bar": [{piece}, "kept"]}}"#));
            assert_eq!(words(&reading.picture.bar), "kept", "{piece}");
            assert_eq!(reading.picture.bar.len(), 1, "{piece}");
            assert!(
                reading.warnings[0].starts_with("bar[0]: ") && reading.warnings[0].contains(why),
                "{piece}: {:?}",
                reading.warnings
            );
        }
        // These keep the piece.
        for (piece, why) in [
            (
                r#"{"text": "a", "colour": "red"}"#,
                "doesn't take \"colour\"",
            ),
            (
                r#"{"text": "a", "color": "lime"}"#,
                "no colour called \"lime\"",
            ),
            (r#"{"text": "a", "color": "red/200"}"#, "from 0 to 100"),
            (r#"{"text": "a", "bold": "yes"}"#, "true or false"),
            (r#"{"text": "a", "icon": "memory"}"#, "both text and icon"),
            (r#"{"meter": 63}"#, "drawn full"),
            (r#"{"graph": [1, "x"]}"#, "drawn as a gap"),
            (r#"{"graph": [1], "style": "pie"}"#, "style is"),
        ] {
            let reading = reading(&format!(r#"{{"bar": [{piece}]}}"#));
            assert_eq!(reading.picture.bar.len(), 1, "{piece}");
            assert!(
                reading.warnings.len() == 1 && reading.warnings[0].contains(why),
                "{piece}: {:?}",
                reading.warnings
            );
        }
    }

    #[test]
    fn a_line_asks_for_the_focus_or_says_which_it_is_about() {
        let read = |focus: &str| reading(&format!(r#"{{"bar": [], "focus": {focus}}}"#));
        let about = Focus {
            project: Some("chasm".into()),
            ..Focus::default()
        };
        for (focus, asked) in [
            ("true", Some(Asked::Plainly)),
            (
                r#"{"project": "chasm", "path": null, "worktree": null, "branch": null}"#,
                Some(Asked::About(about)),
            ),
            ("false", None),
            ("null", None),
        ] {
            let reading = read(focus);
            assert_eq!(reading.focus, asked, "{focus}");
            assert!(reading.warnings.is_empty(), "{:?}", reading.warnings);
        }
        let whole =
            r#"{"focus": {"project": "chasm", "path": null, "worktree": null, "branch": null}}"#;
        let number = r#"{"project": 1, "path": null, "worktree": null, "branch": null}"#;
        for wrong in ["\"chasm\"", "{}", whole, number] {
            let reading = read(wrong);
            assert_eq!(reading.focus, None);
            assert!(reading.warnings[0].starts_with("focus: "), "{wrong}");
        }
    }

    #[test]
    fn a_list_forgives_nulls_and_a_piece_alone() {
        assert!(bar(r#"{"bar": null}"#).is_empty());
        assert!(bar(r#"{"bar": []}"#).is_empty());
        assert_eq!(words(&bar(r#"{"bar": "a"}"#)), "a");
        assert_eq!(words(&bar(r#"{"bar": [null, "a", 7, null]}"#)), "a 7");
    }

    #[test]
    fn colours_read_and_write_back_the_same() {
        for text in ["green", "accent/40", "#ff8800", "#102030/5", "background"] {
            assert_eq!(text.parse::<Color>().unwrap().to_string(), text);
        }
        assert_eq!("#f80".parse::<Color>().unwrap().hue, Hue::Own(0xff8800));
        assert_eq!("red/100".parse::<Color>().unwrap().to_string(), "red");
        for wrong in ["", "Green", "#ff88", "#gggggg", "#+12345", "red/", "red/-1"] {
            assert!(wrong.parse::<Color>().is_err(), "{wrong}");
        }
        let bar = bar(r#"{"bar": [{"meter": 0.5, "color": ["green", "red/50"]}]}"#);
        let paint = bar[0].color.unwrap();
        assert_eq!(paint.color.to_string(), "green");
        assert_eq!(paint.to.unwrap().to_string(), "red/50");
    }

    #[test]
    fn figures_sit_at_the_right_of_their_width_and_words_at_the_left() {
        let align = |piece: &str| match shape(&format!(r#"{{"bar": [{piece}]}}"#)) {
            Shape::Text { align, .. } => align,
            other => panic!("{other:?}"),
        };
        assert_eq!(align(r#"{"text": "81%", "width": 30}"#), Align::End);
        assert_eq!(align(r#"{"text": -4.5, "width": 30}"#), Align::End);
        assert_eq!(align(r#"{"text": "disk", "width": 30}"#), Align::Start);
        assert_eq!(
            align(r#"{"text": "81%", "width": 30, "align": "center"}"#),
            Align::Center
        );
    }

    #[test]
    fn an_svg_there_is_no_room_for_leaves_the_room_to_smaller_ones() {
        let files = |name: &str| match name {
            "big.svg" => Ok("x".repeat(MAX_SVG)),
            "most.svg" => Ok("x".repeat(MAX_SVG - 100)),
            _ => Ok("x".repeat(50)),
        };
        // Of the 512 KB, 100 bytes are left.
        let bigs = r#"{"svg": "big.svg"}, "#.repeat(MAX_SVG_TOTAL / MAX_SVG - 1);
        let line = format!(
            r#"{{"bar": [{bigs}{{"svg": "most.svg"}}, {{"svg": "big.svg"}}, {{"svg": "small.svg"}}]}}"#
        );
        let Reading {
            picture, warnings, ..
        } = read(&line, &files).unwrap();
        assert_eq!(warnings, ["bar[8]: an item's SVGs can be 512 KB together"]);
        assert_eq!(picture.bar.len(), 9);
    }

    #[test]
    fn svg_comes_from_text_or_a_file_beside_the_program() {
        let files = |name: &str| match name {
            "leaf.svg" => Ok("<svg id='leaf'/>".to_owned()),
            "big.svg" => Ok("x".repeat(MAX_SVG + 1)),
            _ => Err("no such file".to_owned()),
        };
        let line = r#"{"bar": [{"icon": "leaf.svg", "color": "original"}, {"svg": "leaf.svg"},
            {"svg": "<svg/>", "height": 18}, {"svg": "big.svg"}, {"icon": "memory", "spin": true}]}"#;
        let Reading {
            picture, warnings, ..
        } = read(line, &files).unwrap();
        assert_eq!(
            warnings,
            ["bar[3]: the SVG is over 64 KB, the most it can be"]
        );
        let leaf = || "<svg id='leaf'/>".to_owned();
        assert_eq!(
            picture.bar[0].shape,
            Shape::Icon {
                icon: Art::Drawn { svg: leaf() },
                size: None,
                original: true,
                spin: None,
            }
        );
        assert_eq!(
            picture.bar[1].shape,
            Shape::Svg {
                svg: leaf(),
                height: None
            }
        );
        assert!(matches!(
            &picture.bar[3].shape,
            Shape::Icon { icon: Art::Named { name }, spin: Some(_), .. } if name == "memory"
        ));
    }

    #[test]
    fn a_picture_stays_within_its_limits() {
        let many = vec!["1"; MAX_PIECES + 5].join(",");
        let reading = reading(&format!(r#"{{"bar": [{many}]}}"#));
        assert_eq!(reading.picture.bar.len(), MAX_PIECES);
        assert_eq!(reading.warnings.len(), 1);

        let mut deep = r#""in""#.to_owned();
        for _ in 0..MAX_DEPTH + 3 {
            deep = format!(r#"{{"row": [{deep}]}}"#);
        }
        let deep = self::reading(&format!(r#"{{"bar": [{deep}]}}"#));
        assert_eq!(words(&deep.picture.bar), "");
        assert!(deep.warnings[0].contains("levels deep"));

        let points: Vec<_> = (0..MAX_POINTS + 10).map(|n| n.to_string()).collect();
        let graph = self::reading(&format!(
            r#"{{"bar": [{{"graph": [{}]}}]}}"#,
            points.join(",")
        ));
        let Shape::Graph { points, .. } = &graph.picture.bar[0].shape else {
            panic!()
        };
        assert_eq!(points.len(), MAX_POINTS);
        assert_eq!(points[0], Some(10.), "the newest are kept");

        let wrong = vec![r#"{"text": 1, "x": 1}"#; 100].join(",");
        let wrong = self::reading(&format!(r#"{{"bar": [{wrong}]}}"#));
        assert_eq!(wrong.warnings.len(), MAX_WARNINGS);
    }

    #[test]
    fn a_picture_survives_the_wire() {
        let line = r##"{"bar": [{"text": "a", "bold": true, "size": 9, "width": 20, "label": "A", "pulse": 2},
            {"ring": 0.4}, {"cells": ["green", null, "#123456/50"], "rows": 2, "gap": 1},
            {"stack": [{"ring": 1}, "7"]}, {"column": [{"meter": 0.63}, {"meter": 0.1}]},
            {"row": ["x"], "spread": true, "width": 200}, {"graph": [1, 2], "style": "bars", "min": -1}],
            "values": {"n": 1.5}}"##;
        let picture = reading(line).picture;
        let wire = serde_json::to_string(&picture).unwrap();
        assert_eq!(serde_json::from_str::<Picture>(&wire).unwrap(), picture);
    }

    #[test]
    fn icons_are_sorted_and_named_once() {
        assert!(ICONS.windows(2).all(|two| two[0] < two[1]));
    }
}
