//! The messages as defined before feature negotiation, frozen verbatim:
//! what a shim or client from then encodes and decodes. Never edit.

use compact_str::CompactString;
use serde::{Deserialize, Serialize};

/// What a shim runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShimKind {
    /// An agent CLI on pipes, spooled to `out.bin`.
    #[default]
    Agent,
    /// A program on a PTY, rendered into [`Frame`]s.
    Pty,
}

/// A message from a client (chasmd or the UI) to a shim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// First message on every connection. The shim refuses another channel
    /// and fences controllers with a lower `epoch`.
    Hello {
        protocol: u16,
        channel: String,
        epoch: u64,
        role: Role,
        /// Whether to send [`Event::Frame`]s; chasmd sets `false`.
        frames: bool,
        /// The session the client means to reach. The shim refuses a
        /// mismatch; `None` skips the check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        /// The run of that session the client means to reach, checked like
        /// `session_id` before the connection can fence a controller.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
    },
    /// Agent: stream `out.bin` from this byte offset.
    Attach {
        from_offset: u64,
    },
    /// Agent: write to the child's stdin. The shim logs the write before
    /// performing it and writes each `req_id` at most once.
    Write {
        req_id: u128,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    /// PTY: input, encoded by the shim against the terminal's live modes.
    Input(InputEvent),
    Resize {
        cols: u16,
        rows: u16,
    },
    /// PTY: scrollback rows by absolute line number.
    GetRows {
        from_abs_line: u64,
        count: u32,
    },
    /// Send a signal to the child's process group.
    Signal {
        sig: i32,
    },
    /// The client has durably consumed output up to this offset. It may
    /// gate exit finalization and nothing else: a shim never reclaims
    /// spooled output, so `out.bin` stays whole for the run's life. A shim
    /// may ignore it and finalize the exit once output is drained and
    /// synced.
    Ack {
        out_offset: u64,
    },
}

/// A connection's role. Only a controller may `Write` or `Signal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Controller,
    Viewer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    Key {
        key: Key,
        mods: Mods,
        /// Text the keystroke produces, if any.
        text: Option<String>,
    },
    /// `col` and `row` are zero-based viewport coordinates.
    Mouse {
        col: u16,
        row: u16,
        button: Button,
        kind: MouseKind,
        mods: Mods,
    },
    Paste(String),
    Focus(bool),
    /// Colors the shim reports in OSC 10/11/12 replies.
    Theme {
        fg: Rgb,
        bg: Rgb,
        cursor: Rgb,
    },
}

/// A logical key, independent of keyboard layout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    /// A character key, unshifted (`"a"` for both `a` and `A`).
    Char(String),
    Enter,
    Tab,
    Backspace,
    Escape,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    /// Function key `F1` to `F35`.
    F(u8),
}

/// Modifier bit set. Unknown bits are preserved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mods(pub u8);

impl Mods {
    pub const SHIFT: u8 = 1 << 0;
    pub const ALT: u8 = 1 << 1;
    pub const CTRL: u8 = 1 << 2;
    pub const SUPER: u8 = 1 << 3;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    /// Motion with no button held.
    None,
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseKind {
    Press,
    Release,
    Motion,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// A message from a shim to a client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    HelloAck {
        protocol: u16,
        kind: ShimKind,
        build_id: String,
        child_pid: i32,
        pgid: i32,
        /// Agent: the start of the spooled output range. Always 0: the shim
        /// never reclaims `out.bin`, so every offset stays readable.
        out_start: u64,
        out_end: u64,
        /// The session this shim runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        /// The run of that session this shim runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
    },
    /// Agent: stdout bytes at this `out.bin` offset.
    Data {
        offset: u64,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    WriteAck {
        req_id: u128,
        state: WriteState,
    },
    /// PTY: rendered terminal state. Boxed: far larger than other events.
    Frame(Box<Frame>),
    /// PTY: answer to [`Request::GetRows`]. Lines before `evicted_before`
    /// are gone from scrollback.
    Rows {
        from_abs_line: u64,
        evicted_before: u64,
        rows: Vec<Row>,
    },
    /// Sent to clients attached now; never replayed.
    Effect(Effect),
    /// PTY: sent to every client, whether or not it takes frames.
    Meta(Meta),
    Exited {
        status: Option<i32>,
        signal: Option<i32>,
        final_offset: u64,
    },
    /// The shim declined a request, or the connection as a whole. See
    /// [`Refusal`] for which reasons close the connection.
    Refused {
        reason: Refusal,
        /// The `Write` this refuses, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req_id: Option<u128>,
        /// Human-readable context, such as the shim's current epoch.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
}

/// Why a shim refused. After a refusal of the `Hello`, or after `Fenced`,
/// the shim closes the connection; the other reasons refuse one request and
/// keep it open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// `Hello`: the client speaks a protocol older than the shim supports.
    UnsupportedProtocol,
    /// `Hello`: the shim belongs to another channel.
    WrongChannel,
    /// `Hello`: the shim runs another session.
    WrongSession,
    /// `Hello`: a controller's epoch is below one the shim has accepted.
    StaleEpoch,
    /// A controller with a higher epoch took over this connection's role.
    Fenced,
    /// `Write` or `Signal` from a viewer, or from a fenced controller.
    NotController,
    /// The child has exited, so the request can't take effect.
    ChildExited,
    /// The shim couldn't record the request durably; it had no effect and
    /// may be retried.
    Unavailable,
    /// The request doesn't apply to this kind of shim.
    Unsupported,
    /// The request is malformed or out of range, such as a first message
    /// other than `Hello`, an `Attach` past the end of the spool, or a
    /// `Write` too large to log.
    BadRequest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteState {
    /// Logged to `in.log`, not yet written to the child.
    Accepted,
    Written,
    Failed,
}

/// Terminal state, either complete or the rows changed since the last frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    /// Bumps on attach and on every full resync.
    pub stream_gen: u64,
    /// Counts the frames sent on this connection; a delta follows the frame
    /// whose `rev` is one less. See [`crate::Screen`].
    pub rev: u64,
    /// `true`: replace the client's whole state.
    pub full: bool,
    /// `(cols, rows)`.
    pub size: (u16, u16),
    pub cursor: Cursor,
    pub alt_screen: bool,
    /// Scrollback rows above the viewport, available through `GetRows`.
    pub history_len: u64,
    /// Changed viewport rows, by zero-based row index.
    pub rows: Vec<(u16, Row)>,
    /// Palette entries the program changed from the theme: on a full frame
    /// all of them, on a delta those changed since. An entry going back to
    /// the theme's color comes as a full frame.
    pub palette: Option<Vec<(u8, Rgb)>>,
    pub title: Option<String>,
    /// Absolute line number of the oldest scrollback row, so viewport row
    /// `r` is line `history_start + history_len + r`. Lines numbered below
    /// it are gone.
    #[serde(default)]
    pub history_start: u64,
}

/// Zero-based viewport cursor position and appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
    HollowBlock,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Row {
    /// The line continues on the next row (soft wrap).
    pub wrapped: bool,
    pub cells: Vec<Cell>,
}

/// One grid cell. A full frame carries thousands, so fields holding their
/// usual value are left off the wire and decode to that value.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cell {
    /// One grapheme cluster.
    pub text: CompactString,
    #[serde(default, skip_serializing_if = "is_default")]
    pub width: Width,
    #[serde(default = "Color::fg", skip_serializing_if = "Color::is_fg")]
    pub fg: Color,
    #[serde(default = "Color::bg", skip_serializing_if = "Color::is_bg")]
    pub bg: Color,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<Color>,
    /// Attribute bits, see the `FLAG_*` constants.
    #[serde(default, skip_serializing_if = "is_default")]
    pub flags: u16,
    /// Hyperlink id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<u32>,
}

impl Cell {
    pub const FLAG_BOLD: u16 = 1 << 0;
    pub const FLAG_DIM: u16 = 1 << 1;
    pub const FLAG_ITALIC: u16 = 1 << 2;
    pub const FLAG_UNDERLINE: u16 = 1 << 3;
    pub const FLAG_DOUBLE_UNDERLINE: u16 = 1 << 4;
    pub const FLAG_UNDERCURL: u16 = 1 << 5;
    pub const FLAG_DOTTED_UNDERLINE: u16 = 1 << 6;
    pub const FLAG_DASHED_UNDERLINE: u16 = 1 << 7;
    pub const FLAG_INVERSE: u16 = 1 << 8;
    pub const FLAG_HIDDEN: u16 = 1 << 9;
    pub const FLAG_STRIKEOUT: u16 = 1 << 10;
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Width {
    #[default]
    Single,
    /// First column of a double-width grapheme; holds its text.
    Wide,
    /// Second column of a double-width grapheme; empty.
    Spacer,
}

/// Palette references stay symbolic so the UI can apply its theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Color {
    Indexed(u8),
    Rgb(Rgb),
    Named(NamedColor),
}

impl Color {
    /// The theme's default foreground.
    pub const fn fg() -> Self {
        Color::Named(NamedColor::Foreground)
    }

    /// The theme's default background.
    pub const fn bg() -> Self {
        Color::Named(NamedColor::Background)
    }

    fn is_fg(&self) -> bool {
        *self == Self::fg()
    }

    fn is_bg(&self) -> bool {
        *self == Self::bg()
    }
}

/// Theme colors outside the 256-color palette, whose entries use
/// [`Color::Indexed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NamedColor {
    Foreground,
    Background,
    Cursor,
    BrightForeground,
    DimForeground,
    DimBlack,
    DimRed,
    DimGreen,
    DimYellow,
    DimBlue,
    DimMagenta,
    DimCyan,
    DimWhite,
}

/// A live-only side effect, never replayed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Bell,
    Clipboard(String),
    Notify { title: String, body: String },
}

/// Session metadata chasmd folds into sidebar state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Meta {
    Title(String),
    Cwd(String),
    /// Foreground process.
    Fg {
        name: String,
    },
    /// Output happened; coalesced to about 1 Hz.
    Activity {
        out_offset: u64,
    },
    Bell {
        seq: u64,
    },
    /// OSC 133 command end, when the shell reports it.
    CommandFinished {
        status: Option<i32>,
    },
}
