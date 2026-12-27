use compact_str::CompactString;
use serde::{Deserialize, Serialize};

use crate::Features;

/// What a shim runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShimKind {
    /// An agent CLI on pipes, spooled to `out.bin`.
    #[default]
    Agent,
    /// A program on a PTY, rendered into [`Frame`]s.
    Pty,
}

/// Reserved response IDs are private even when the requesting connection is gone.
pub const PRIVATE_PREFIX: &str = "chasm-private-";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateLine(#[serde(with = "serde_bytes")] pub Vec<u8>);

impl std::fmt::Debug for PrivateLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<private>")
    }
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
        /// Features the client offers. See [`Features`].
        #[serde(default, skip_serializing_if = "Features::is_empty")]
        features: Features,
    },
    /// Agent: stream `out.bin` from this byte offset.
    Attach { from_offset: u64 },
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
        /// Width of one cell in physical pixels; 0 when unknown.
        #[serde(default, skip_serializing_if = "is_default")]
        cell_width: u16,
        /// Height of one cell in physical pixels; 0 when unknown.
        #[serde(default, skip_serializing_if = "is_default")]
        cell_height: u16,
    },
    /// PTY: scrollback rows by absolute line number.
    GetRows { from_abs_line: u64, count: u32 },
    /// Send a signal to the child's process group.
    Signal { sig: i32 },
    /// A portable signal to the run, or its foreground group when specified.
    SendSignal {
        signal: chasm_core::os::Signal,
        foreground: Option<i32>,
    },
    /// PTY: send `sig` to the terminal's foreground process group, only
    /// while that is `pgid` and not the shell's own group. Refused as
    /// `Unavailable` otherwise. Needs [`Features::SIGNAL_FOREGROUND`].
    SignalForeground { sig: i32, pgid: i32 },
    /// The client has durably consumed output up to this offset. It may
    /// gate exit finalization and nothing else: a shim never reclaims
    /// spooled output, so `out.bin` stays whole for the run's life. A shim
    /// may ignore it and finalize the exit once output is drained and
    /// synced.
    Ack { out_offset: u64 },
    /// PTY display: stop sending frames (`on: false`) until asked to
    /// start again (`on: true`). Events still come, and the program's exit
    /// still brings its last frame before `Exited`. Starting again sends
    /// what changed since the last frame. Needs [`Features::PAUSE_FRAMES`].
    Frames { on: bool },
    /// PTY: find `query` in the lines `GetRows` serves, answered by
    /// [`Event::Found`]. Needs [`Features::FIND`].
    Find(FindQuery),
    /// PTY display: drop the primary screen's scrollback and the rows above
    /// the cursor, whose row becomes the top one. The alternate screen is
    /// left alone: its program would lose track of what it drew. Needs
    /// [`Features::CLEAR`].
    Clear,
    /// Controller only, without logging or replay.
    Private(PrivateLine),
    /// PTY: this connection sends the input of viewer `viewer`, an ID the
    /// viewer drew at random and keeps across its connections. Answered by
    /// [`Event::InputResumed`]. Needs [`Features::NUMBERED_INPUT`].
    ResumeInput { viewer: u128 },
    /// PTY: input `seq` of the viewer that [`Request::ResumeInput`] named,
    /// counted from 1. The shim takes each number once and in order,
    /// whichever connection brings it: one it has taken is only
    /// acknowledged again, one that doesn't follow the last is ignored.
    /// Acknowledged by [`Event::InputTaken`]. Needs
    /// [`Features::NUMBERED_INPUT`].
    NumberedInput { seq: u64, input: InputEvent },
    /// PTY: type `command` and Enter at the prompt of the shell the shim
    /// runs, once at most, and only while the shell surely waits there with
    /// nothing typed. Its lines run as one paste of them would. A shell that
    /// isn't there now is waited for for `wait_ms`, unless someone starts to
    /// type at its prompt first. Answered by [`Event::Ran`]. Needs
    /// [`Features::RUN`].
    Run {
        id: u64,
        command: String,
        #[serde(default, skip_serializing_if = "is_default")]
        wait_ms: u32,
    },
}

/// The most text one input event may carry, as a paste or a key's text, in
/// bytes. A PTY shim refuses more.
pub const MAX_INPUT_TEXT: usize = 256 * 1024;

/// The longest [`FindQuery::query`] a shim searches for, in bytes.
pub const MAX_FIND_QUERY: usize = 4096;

/// What [`Request::Find`] looks for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindQuery {
    /// Names the answer, [`Found::id`].
    pub id: u64,
    pub query: String,
    /// `query` is a regular expression rather than literal text.
    #[serde(default, skip_serializing_if = "is_default")]
    pub regex: bool,
    /// Letters match only in the same case.
    #[serde(default, skip_serializing_if = "is_default")]
    pub case_sensitive: bool,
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
        /// Anything but [`KeyKind::Press`] needs [`Features::KEY_EVENTS`]:
        /// a shim without it reads every key event as a press.
        #[serde(default, skip_serializing_if = "is_default")]
        kind: KeyKind,
        /// The key with Shift on the current layout, when it differs from
        /// `key` (kitty alternate keys).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shifted_key: Option<char>,
        /// The key at the same physical position on the standard US
        /// layout, when it differs from `key` (kitty alternate keys).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_layout_key: Option<char>,
    },
    /// `col` and `row` are zero-based viewport coordinates.
    Mouse {
        col: u16,
        row: u16,
        button: Button,
        kind: MouseKind,
        mods: Mods,
    },
    /// Clipboard text, bracketed when the program enabled bracketed paste.
    Paste(String),
    /// The client's terminal view gained or lost focus. With
    /// [`Features::OWNERSHIP`], gaining it makes a viewer the owner.
    Focus(bool),
    /// Colors the shim reports in OSC 10/11/12 replies and, with `ansi`,
    /// OSC 4 replies for palette entries 0-15 the program hasn't set.
    Theme {
        fg: Rgb,
        bg: Rgb,
        cursor: Rgb,
        /// Palette entries 0-15, normal then bright; `None` for xterm's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ansi: Option<[Rgb; 16]>,
    },
    /// Text an input method committed, typed as is and never bracketed.
    /// Needs [`Features::IME_COMMIT`].
    ImeCommit { text: String },
}

impl InputEvent {
    /// A key press with no alternate keys.
    pub fn key(key: Key, mods: Mods, text: Option<String>) -> Self {
        InputEvent::Key {
            key,
            mods,
            text,
            kind: KeyKind::Press,
            shifted_key: None,
            base_layout_key: None,
        }
    }
}

/// What happened to a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyKind {
    #[default]
    Press,
    /// Auto-repeat while held.
    Repeat,
    Release,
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
        /// The features this connection uses: a subset of those the
        /// client offered.
        #[serde(default, skip_serializing_if = "Features::is_empty")]
        features: Features,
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
        /// The [`Frame::history_gen`] the rows were read in. A client keeps
        /// the rows only if its screen had this generation when it asked
        /// and still has it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history_gen: Option<u64>,
        /// The URI of every [`Cell::link`] in `rows`. The IDs are this
        /// page's own, not those of the frame stream.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        links: Vec<Hyperlink>,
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
    /// PTY: whether this connection now owns the terminal's size, theme and
    /// clipboard writes (OSC 52). Needs [`Features::OWNERSHIP`]. Sent after
    /// `HelloAck` and on every change. One viewer owns at a time: the last
    /// to report `Focus(true)`, until it disconnects. A controller never
    /// owns. A size claimed with [`Features::CLAIM_GEOMETRY`] isn't
    /// ownership and isn't reported.
    Ownership {
        owned: bool,
    },
    /// PTY: answer to [`Request::Find`]. Needs [`Features::FIND`].
    Found(Found),
    /// Unspooled response or provider notification for the controller.
    Private(PrivateLine),
    /// PTY: answer to [`Request::ResumeInput`]: the last input taken from
    /// the viewer, or `None` if the shim doesn't know it. It remembers a
    /// viewer while that is connected, and a bounded number of others.
    InputResumed {
        taken: Option<u64>,
    },
    /// PTY: every [`Request::NumberedInput`] up to `seq` is taken: it goes
    /// to the program without the viewer's help. With `resend`, input after
    /// it was turned away because the program wasn't reading and there was
    /// no room, and has to be sent again; there is room now.
    InputTaken {
        seq: u64,
        resend: bool,
    },
    /// PTY: whether the command of [`Request::Run`] `id` was typed. If it
    /// wasn't, it never will be.
    Ran {
        id: u64,
        typed: bool,
    },
}

/// Where a [`Request::Find`]'s query matched: every match in primary
/// scrollback and, unless the alternate screen is active, the primary
/// viewport, oldest first. A match runs across soft-wrapped rows but never
/// past a line break.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// The request's [`FindQuery::id`].
    pub id: u64,
    /// The [`Frame::history_gen`] the line numbers are in.
    pub history_gen: u64,
    pub matches: Vec<FindMatch>,
    /// More matched than `matches` holds: the oldest are left out.
    #[serde(default, skip_serializing_if = "is_default")]
    pub truncated: bool,
    /// Why the query couldn't be searched for, such as an invalid regular
    /// expression; `matches` is then empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A match's cells, from its first to its last, by absolute line number
/// as `GetRows` names lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindMatch {
    pub start_line: u64,
    pub start_col: u16,
    pub end_line: u64,
    /// The column after the match's last cell on `end_line`.
    pub end_col: u16,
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
    /// `Write`, `Signal` or `SignalForeground` from a viewer, or from a
    /// fenced controller.
    NotController,
    /// The child has exited, so the request can't take effect.
    ChildExited,
    /// The shim couldn't record the request durably, or a PTY's program
    /// isn't reading its input and the shim's queue for it is full; it had
    /// no effect and may be retried.
    Unavailable,
    /// The request doesn't apply to this kind of shim, or needs features
    /// the connection didn't negotiate.
    Unsupported,
    /// The request is malformed or out of range, such as a first message
    /// other than `Hello`, an `Attach` past the end of the spool, a `Write`
    /// too large to log, or a paste too large for a PTY shim to take.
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
///
/// Decoding a frame unpacks [`Frame::packed`] into [`Frame::rows`]; a frame
/// whose packed rows don't decode fails to decode as a whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireFrame")]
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
    /// While `alt_screen` is set, the history fields and `GetRows` cover
    /// the primary screen's scrollback, and viewport rows have no line
    /// numbers.
    pub history_len: u64,
    /// Changed viewport rows, by zero-based row index.
    pub rows: Vec<(u16, Row)>,
    /// Palette entries the program changed from the theme: on a full frame
    /// all of them, on a delta those changed since. An entry going back to
    /// the theme's color is in `palette_resets`.
    pub palette: Option<Vec<(u8, Rgb)>>,
    pub title: Option<String>,
    /// Absolute line number of the oldest scrollback row, so viewport row
    /// `r` is line `history_start + history_len + r`. Lines numbered below
    /// it are gone.
    #[serde(default)]
    pub history_start: u64,
    /// Changes when absolute line numbers stop naming the rows they named,
    /// as on reflow or a cleared scrollback, so `Rows` read under another
    /// generation are stale. `None` from a shim that doesn't track it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_gen: Option<u64>,
    /// Input modes the program set. A full frame without them comes from a
    /// shim that doesn't report modes; a delta without them leaves them
    /// unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<Modes>,
    /// Palette entries going back to the theme's color since the last
    /// frame. A delta carrying any needs [`Features::PALETTE_RESETS`];
    /// without it, a reset comes as a full frame.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette_resets: Vec<u8>,
    /// Default colors the program changed from the theme (OSC 10/11/12).
    /// When present it replaces all three, so a color absent from it is
    /// the theme's. A full frame without it has none; a delta without it
    /// leaves them unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_colors: Option<DefaultColors>,
    /// The URI of every [`Cell::link`] in `rows`. An ID names one URI for
    /// the life of the stream (`stream_gen`). A shim may leave a cell's
    /// link out, clearing its `link`, to keep a message within
    /// [`MAX_FRAME_LEN`](crate::MAX_FRAME_LEN).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Hyperlink>,
    /// Viewport rows that moved since the last frame, applied before
    /// `rows`, which then replace every row the shift left without
    /// contents. Only on a delta; needs [`Features::PACKED_FRAMES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift: Option<RowShift>,
    /// More rows, in the encoding of [`crate::packed`], as indices and rows
    /// like `rows` but much smaller and quicker to encode and decode. A
    /// row is in either `rows` or here. Decoding moves them to `rows`.
    /// Needs [`Features::PACKED_FRAMES`].
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub packed: Option<Vec<u8>>,
}

impl Frame {
    /// Viewport rows whose contents this frame may change: those it
    /// replaces and those its shift moves.
    pub fn changed_rows(&self) -> impl Iterator<Item = u16> + '_ {
        let shifted = self.shift.map_or(0..0, |s| s.top..s.bottom);
        shifted.chain(self.rows.iter().map(|(i, _)| *i))
    }
}

/// [`Frame`] as it is on the wire, its rows possibly packed.
#[derive(Deserialize)]
struct WireFrame {
    stream_gen: u64,
    rev: u64,
    full: bool,
    size: (u16, u16),
    cursor: Cursor,
    alt_screen: bool,
    history_len: u64,
    rows: Vec<(u16, Row)>,
    palette: Option<Vec<(u8, Rgb)>>,
    title: Option<String>,
    #[serde(default)]
    history_start: u64,
    #[serde(default)]
    history_gen: Option<u64>,
    #[serde(default)]
    modes: Option<Modes>,
    #[serde(default)]
    palette_resets: Vec<u8>,
    #[serde(default)]
    default_colors: Option<DefaultColors>,
    #[serde(default)]
    links: Vec<Hyperlink>,
    #[serde(default)]
    shift: Option<RowShift>,
    #[serde(default, with = "serde_bytes")]
    packed: Option<Vec<u8>>,
}

impl TryFrom<WireFrame> for Frame {
    type Error = crate::packed::PackError;

    fn try_from(wire: WireFrame) -> Result<Self, Self::Error> {
        // Destructured, so a field added to `Frame` without `WireFrame`
        // doesn't compile.
        let WireFrame {
            stream_gen,
            rev,
            full,
            size,
            cursor,
            alt_screen,
            history_len,
            mut rows,
            palette,
            title,
            history_start,
            history_gen,
            modes,
            palette_resets,
            default_colors,
            links,
            shift,
            packed,
        } = wire;
        if let Some(packed) = packed {
            let mut unpacked = Vec::new();
            crate::packed::unpack_rows(&packed, &mut unpacked)?;
            if rows.len() + unpacked.len() > usize::from(crate::MAX_ROWS) {
                return Err(crate::packed::PackError);
            }
            if rows.is_empty() {
                rows = unpacked;
            } else {
                rows.extend(unpacked);
            }
        }
        Ok(Frame {
            stream_gen,
            rev,
            full,
            size,
            cursor,
            alt_screen,
            history_len,
            rows,
            palette,
            title,
            history_start,
            history_gen,
            modes,
            palette_resets,
            default_colors,
            links,
            shift,
            packed: None,
        })
    }
}

/// Viewport rows `top..bottom` moving up by `delta` rows, or down when it
/// is negative, as a scroll inside that region moves them. The rows that
/// move out of the region are gone, and those that move in have no
/// contents until the frame's rows replace them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RowShift {
    pub top: u16,
    /// Exclusive.
    pub bottom: u16,
    pub delta: i16,
}

impl RowShift {
    /// Rows that have no contents after the shift.
    pub fn exposed(&self) -> std::ops::Range<u16> {
        let d = self.delta.unsigned_abs();
        if self.delta > 0 {
            self.bottom.saturating_sub(d)..self.bottom
        } else {
            self.top..self.top.saturating_add(d).min(self.bottom)
        }
    }

    /// Whether the shift moves some rows within `rows` viewport rows.
    pub fn is_valid(&self, rows: u16) -> bool {
        self.top < self.bottom
            && self.bottom <= rows
            && self.delta != 0
            && self.delta.unsigned_abs() < self.bottom - self.top
    }

    /// Moves `rows` as the shift does, leaving the exposed rows as they
    /// were; [`Self::is_valid`] for their count.
    pub fn apply<T>(&self, rows: &mut [T]) {
        let region = &mut rows[usize::from(self.top)..usize::from(self.bottom)];
        let d = usize::from(self.delta.unsigned_abs());
        if self.delta > 0 {
            region.rotate_left(d);
        } else {
            region.rotate_right(d);
        }
    }
}

/// Terminal modes that change what a client sends. Unknown bits are
/// preserved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Modes(pub u16);

impl Modes {
    /// Report button presses and releases (DECSET 1000).
    pub const MOUSE_CLICK: u16 = 1 << 0;
    /// Also report motion with a button held (DECSET 1002).
    pub const MOUSE_DRAG: u16 = 1 << 1;
    /// Also report motion with no button held (DECSET 1003).
    pub const MOUSE_MOTION: u16 = 1 << 2;
    /// SGR mouse encoding (DECSET 1006).
    pub const MOUSE_SGR: u16 = 1 << 3;
    /// UTF-8 mouse encoding (DECSET 1005).
    pub const MOUSE_UTF8: u16 = 1 << 4;
    /// Bracketed paste (DECSET 2004).
    pub const BRACKETED_PASTE: u16 = 1 << 5;
    /// Focus in and out reports (DECSET 1004).
    pub const FOCUS_REPORTING: u16 = 1 << 6;
    /// Application cursor keys (DECCKM).
    pub const APP_CURSOR: u16 = 1 << 7;
    /// Application keypad (DECKPAM).
    pub const APP_KEYPAD: u16 = 1 << 8;
    /// Wheel scrolls as arrow keys on the alternate screen (DECSET 1007).
    pub const ALTERNATE_SCROLL: u16 = 1 << 9;
    /// Any mouse reporting.
    pub const MOUSE_ANY: u16 = Self::MOUSE_CLICK | Self::MOUSE_DRAG | Self::MOUSE_MOTION;

    pub const fn contains(self, bits: u16) -> bool {
        self.0 & bits == bits
    }

    pub const fn intersects(self, bits: u16) -> bool {
        self.0 & bits != 0
    }
}

/// Default colors a program overrides; `None` keeps the theme's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DefaultColors {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Rgb>,
}

/// An OSC 8 hyperlink target, by the ID cells refer to it with.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hyperlink {
    pub id: u32,
    pub uri: String,
}

/// Zero-based viewport cursor position and appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub visible: bool,
    /// The program asked for a blinking cursor (DECSCUSR or DEC mode 12).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blinking: bool,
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

impl Row {
    /// The heap bytes its cells take, not counting graphemes too long to
    /// keep inline.
    pub fn held_bytes(&self) -> usize {
        self.cells.capacity() * size_of::<Cell>()
    }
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
    /// Hyperlink ID, resolved by the `links` table of the message carrying
    /// the cell.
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
    /// Padding at the end of a soft-wrapped row, left where a wide
    /// grapheme didn't fit and moved to the next row; not part of the text.
    pub const FLAG_WRAP_PADDING: u16 = 1 << 11;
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
