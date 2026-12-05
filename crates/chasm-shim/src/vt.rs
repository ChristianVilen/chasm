//! The PTY shim's terminal: a headless `alacritty_terminal::Term` plus what
//! the shim adds around it. No I/O, so tests drive it directly.
//!
//! - Queries (DSR, DA, kitty flags, OSC 4/10/11/12 colors, text area and
//!   cell size) are answered here: the shim is the only terminal its
//!   program has.
//! - Bell, OSC 52 clipboard stores and OSC 9/777 notifications become live
//!   [`Effect`]s; title, OSC 7 cwd and OSC 133 command ends become [`Meta`].
//!   A side parser sees the OSCs `Term` ignores.
//! - Primary scrollback lines get absolute numbers that never repeat,
//!   counting the lines evicted or cleared from history, so `GetRows` can say
//!   which lines are gone. A history generation changes whenever lines are
//!   renumbered or cleared rather than evicted, so pages read before it are
//!   known to be stale. The primary history stays readable, and numbered,
//!   while the alternate screen is active.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{self, Processor};
use alacritty_terminal::vte::{self, Params, Perform};
use chasm_shim_protocol::{Effect, Meta, Rgb};

use crate::frames::{Renderer, Snapshot};

/// Most bytes of title kept; a longer one is cut.
pub const MAX_TITLE: usize = 4096;
/// Most bytes of clipboard text an OSC 52 write may set; a longer write
/// is dropped whole, as a cut one would paste something else.
pub const MAX_CLIPBOARD: usize = 1 << 20;
/// Most bytes kept of a notification's title, and of its body; longer
/// ones are cut.
pub const MAX_NOTIFY: usize = 4096;
/// Longest OSC 7 directory, in bytes once decoded; a longer one is
/// dropped, as a cut path names another directory.
pub const MAX_CWD: usize = 4096;
/// Scrollback lines kept for the primary screen.
pub const HISTORY: usize = 10_000;
/// Output is fed to the terminal in slices this long, so history can't
/// outgrow the slack above [`HISTORY`] between two counts: every scrolled
/// line takes at least one byte, and a CSI scrolls at most a screen.
const SLICE: usize = 512;

/// The colors a client paints with, used to answer color queries the
/// program hasn't overridden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    /// Palette entries 0-15; `None` for xterm's.
    pub ansi: Option<[Rgb; 16]>,
}

impl Default for Theme {
    fn default() -> Self {
        let rgb = |r, g, b| Rgb { r, g, b };
        Self {
            fg: rgb(0xd4, 0xd4, 0xd4),
            bg: rgb(0x1e, 0x1e, 0x1e),
            cursor: rgb(0xd4, 0xd4, 0xd4),
            ansi: None,
        }
    }
}

/// Something feeding output produced besides a new screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    /// Bytes for the program: answers to its queries.
    Reply(Vec<u8>),
    Effect(Effect),
    Meta(Meta),
}

#[derive(Clone, Copy, Debug)]
struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Collects the terminal's events while it is borrowed by the parser.
#[derive(Clone, Default)]
pub struct Events(Arc<Mutex<Vec<TermEvent>>>);

impl EventListener for Events {
    fn send_event(&self, event: TermEvent) {
        self.0.lock().unwrap().push(event);
    }
}

pub struct Core {
    term: Term<Events>,
    events: Events,
    parser: Processor<Unbuffered>,
    side: vte::Parser,
    /// Bytes the side scan takes one at a time: given more than one byte
    /// while it holds part of a character, `vte` can take the bytes after
    /// the character as part of it.
    side_bytewise: u8,
    scan: SideScan,
    theme: Theme,
    title: String,
    bell_seq: u64,
    /// Absolute line number of the oldest primary scrollback line.
    history_start: u64,
    /// Changes when primary lines are renumbered (resize) or cleared, but
    /// not when the oldest are evicted: `history_start` tells of those.
    history_gen: u64,
    /// Primary history length at the last count.
    primary_history: usize,
    /// Screen lines the primary history's growth room was sized for.
    slack_lines: usize,
    /// Bumped by every change a client may need to see, except while a
    /// synchronized update holds it.
    rev: u64,
    /// While the program is in a synchronized update (mode 2026), when the
    /// hold on `rev` expires.
    hold: Option<Instant>,
    /// Output arrived while `rev` was held.
    held_change: bool,
    /// The screen as it was when the synchronized update began: what
    /// clients see until it ends, unless they saw that revision rendered.
    frozen: Option<Arc<Snapshot>>,
    /// The revision last rendered into a [`Snapshot`].
    rendered: Option<u64>,
    renderer: Renderer,
    /// The start of a UTF-8 sequence the last parsed bytes ended inside.
    utf8_tail: Vec<u8>,
}

/// Longest a synchronized update holds back frames, as in other terminals.
const SYNC_TIMEOUT: Duration = Duration::from_millis(150);

/// Makes the parser apply every byte as it arrives. Synchronized updates
/// are held back from clients by [`Core`] instead, so the grid, and the
/// history count, never lag the output.
#[derive(Default)]
struct Unbuffered;

impl ansi::Timeout for Unbuffered {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

impl Core {
    pub fn new(cols: u16, rows: u16) -> Self {
        let size = Size {
            cols: usize::from(cols.max(2)),
            lines: usize::from(rows.max(1)),
        };
        let events = Events::default();
        let config = Config {
            scrolling_history: HISTORY + SLICE * size.lines,
            kitty_keyboard: true,
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, events.clone()),
            events,
            parser: Processor::new(),
            side: vte::Parser::new(),
            side_bytewise: 0,
            scan: SideScan::default(),
            theme: Theme::default(),
            title: String::new(),
            bell_seq: 0,
            history_start: 0,
            history_gen: 1,
            primary_history: 0,
            slack_lines: size.lines,
            rev: 0,
            hold: None,
            held_change: false,
            frozen: None,
            rendered: None,
            renderer: Renderer::default(),
            utf8_tail: Vec::new(),
        }
    }

    pub fn term(&self) -> &Term<Events> {
        &self.term
    }

    /// The terminal, with what renders it for clients.
    pub fn term_and_renderer(&mut self) -> (&mut Term<Events>, &mut Renderer) {
        (&mut self.term, &mut self.renderer)
    }

    /// Bumped when link wire IDs start over.
    pub fn link_epoch(&self) -> u64 {
        self.renderer.link_epoch()
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn history_start(&self) -> u64 {
        self.history_start
    }

    pub fn history_gen(&self) -> u64 {
        self.history_gen
    }

    /// The primary screen's grid, also while the alternate screen is
    /// active.
    pub fn primary_grid(&self) -> &Grid<Cell> {
        self.term.primary_grid()
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Sets the cell size in pixels that size queries report; 0 when
    /// unknown. Changes nothing a client sees.
    pub fn set_cell_size(&mut self, width: u16, height: u16) {
        self.scan.cell_size = (width, height);
    }

    /// Processes program output.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<Output>) {
        if bytes.is_empty() {
            return;
        }
        // `start` is where the terminal is up to, `end` the side scan; the
        // scan stops right after a boundary byte, and never runs more than
        // a slice ahead.
        let (mut start, mut end) = (0, 0);
        while end < bytes.len() {
            let mut limit = bytes.len().min(start + SLICE);
            if self.side_bytewise == 0 {
                let whole = end + complete_utf8_len(&bytes[end..limit]);
                if whole > end {
                    limit = whole;
                } else {
                    // A character's first bytes: these, and the up to
                    // three that end it.
                    self.side_bytewise = 4;
                }
            }
            if self.side_bytewise > 0 {
                self.side_bytewise -= 1;
                limit = end + 1;
            }
            end += self
                .side
                .advance_until_terminated(&mut self.scan, &bytes[end..limit]);
            if self.scan.boundary {
                // Count what came before the sequence, then the sequence
                // alone: lines added in the same write must not be taken
                // for kept ones.
                self.scan.boundary = false;
                let last = end - 1;
                self.advance(&bytes[start..last], out);
                if std::mem::take(&mut self.scan.reset) {
                    // The reset wipes the primary screen too.
                    self.retire_primary();
                    self.primary_history = 0;
                }
                self.advance(&bytes[last..end], out);
                start = end;
            } else if end - start == SLICE {
                self.advance(&bytes[start..end], out);
                start = end;
            }
        }
        self.advance(&bytes[start..], out);
        // After the bytes, so a synchronized update they start is held
        // from its first byte.
        self.changed();
    }

    fn advance(&mut self, bytes: &[u8], out: &mut Vec<Output>) {
        if !bytes.is_empty() {
            self.parse(bytes);
        }
        self.count_history();
        self.drain_events(out);
        out.append(&mut self.scan.out);
        match self.scan.sync.take() {
            Some(true) => {
                // The update's start is a boundary: these bytes end with
                // it, so the screen is as the update found it. Unless that
                // revision is rendered already, it is rendered now, to be
                // shown until the update ends.
                if self.hold.is_none() && self.rendered != Some(self.rev) {
                    self.frozen = Some(Arc::new(Snapshot::of(self)));
                }
                self.hold = Some(Instant::now() + SYNC_TIMEOUT);
            }
            // Also a boundary: the update is published before another
            // can start.
            Some(false) if self.hold.is_some() => {
                self.held_change = true;
                self.stop_sync();
            }
            Some(false) | None => {}
        }
    }

    /// Parses `bytes`, holding back a UTF-8 sequence they end inside of
    /// until the rest arrives: the parser loses the character after one
    /// that is split across calls.
    fn parse(&mut self, bytes: &[u8]) {
        let joined;
        let bytes = if self.utf8_tail.is_empty() {
            bytes
        } else {
            let mut tail = std::mem::take(&mut self.utf8_tail);
            tail.extend_from_slice(bytes);
            joined = tail;
            &joined
        };
        let end = complete_utf8_len(bytes);
        self.parser.advance(&mut self.term, &bytes[..end]);
        self.utf8_tail.extend_from_slice(&bytes[end..]);
    }

    fn changed(&mut self) {
        if self.hold.is_some() {
            self.held_change = true;
        } else {
            self.held_change = false;
            self.rev += 1;
        }
    }

    /// While the program is in a synchronized update, when it times out.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.hold
    }

    /// While the program is in a synchronized update, the screen as the
    /// update found it: render this instead of the terminal.
    pub fn frozen(&self) -> Option<Arc<Snapshot>> {
        self.frozen.clone()
    }

    /// Notes that the current revision was rendered.
    pub(crate) fn note_rendered(&mut self) {
        self.rendered = Some(self.rev);
    }

    /// Ends a synchronized update: what it changed becomes visible.
    pub fn stop_sync(&mut self) {
        self.hold = None;
        self.frozen = None;
        if std::mem::take(&mut self.held_change) {
            self.rev += 1;
        }
    }

    /// Resizes the terminal. Every line gets a new number: reflow changes
    /// what the old numbers referred to.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let size = Size {
            cols: usize::from(cols.max(2)),
            lines: usize::from(rows.max(1)),
        };
        let grid = self.term.grid();
        if (grid.columns(), grid.screen_lines()) == (size.cols, size.lines) {
            return;
        }
        self.retire_primary();
        self.term.resize(size);
        // Reflow changes the history's length; that is not a clear.
        self.primary_history = self.term.primary_grid().history_size();
        self.count_history();
        // A synchronized update in progress shows as it is: the screen
        // it found no longer fits.
        self.hold = None;
        self.frozen = None;
        self.held_change = false;
        self.rev += 1;
    }

    /// Gives every primary line, viewport included, up for one about to
    /// be replaced: later lines are numbered past them, under a new
    /// generation.
    fn retire_primary(&mut self) {
        let primary = self.term.primary_grid();
        self.history_start += (primary.history_size() + primary.screen_lines()) as u64;
        self.history_gen += 1;
    }

    /// Trims primary history to [`HISTORY`], counting what it drops, and
    /// counts lines cleared from it (`CSI 3 J`).
    fn count_history(&mut self) {
        let grid = self.term.primary_grid();
        let now = grid.history_size();
        let lines = grid.screen_lines();
        if now < self.primary_history {
            self.history_start += (self.primary_history - now) as u64;
            self.history_gen += 1;
        }
        let grid = self.term.primary_grid_mut();
        if now > HISTORY {
            self.history_start += (now - HISTORY) as u64;
            grid.update_history(HISTORY);
        }
        if now > HISTORY || self.slack_lines != lines {
            // Room to grow past HISTORY until the next count.
            grid.update_history(HISTORY + SLICE * lines);
            self.slack_lines = lines;
        }
        self.primary_history = now.min(HISTORY);
    }

    fn drain_events(&mut self, out: &mut Vec<Output>) {
        let events = std::mem::take(&mut *self.events.0.lock().unwrap());
        for event in events {
            match event {
                TermEvent::PtyWrite(text) => out.push(Output::Reply(text.into_bytes())),
                TermEvent::ColorRequest(index, format) => {
                    let color =
                        self.term.colors()[index].unwrap_or_else(|| self.default_color(index));
                    let color = ansi::Rgb {
                        r: color.r,
                        g: color.g,
                        b: color.b,
                    };
                    out.push(Output::Reply(format(color).into_bytes()));
                }
                TermEvent::TextAreaSizeRequest(format) => {
                    let grid = self.term.grid();
                    let size = WindowSize {
                        num_lines: grid.screen_lines() as u16,
                        num_cols: grid.columns() as u16,
                        cell_width: self.scan.cell_size.0,
                        cell_height: self.scan.cell_size.1,
                    };
                    out.push(Output::Reply(format(size).into_bytes()));
                }
                TermEvent::Bell => {
                    self.bell_seq += 1;
                    out.push(Output::Effect(Effect::Bell));
                    out.push(Output::Meta(Meta::Bell { seq: self.bell_seq }));
                }
                TermEvent::ClipboardStore(_, text) if text.len() <= MAX_CLIPBOARD => {
                    out.push(Output::Effect(Effect::Clipboard(text)));
                }
                TermEvent::Title(title) => self.set_title(title, out),
                TermEvent::ResetTitle => self.set_title(String::new(), out),
                _ => {}
            }
        }
    }

    fn set_title(&mut self, title: String, out: &mut Vec<Output>) {
        let title = cut(title, MAX_TITLE);
        if title != self.title {
            self.title.clone_from(&title);
            out.push(Output::Meta(Meta::Title(title)));
        }
    }

    /// The color answering a query for palette `index` that the program
    /// hasn't set: the theme's, or xterm's default palette.
    fn default_color(&self, index: usize) -> ansi::Rgb {
        let rgb = match index {
            0..=15 => self
                .theme
                .ansi
                .map_or_else(|| xterm_color(index as u8), |ansi| ansi[index]),
            16..=255 => xterm_color(index as u8),
            i if i == ansi::NamedColor::Background as usize => self.theme.bg,
            i if i == ansi::NamedColor::Cursor as usize => self.theme.cursor,
            _ => self.theme.fg,
        };
        ansi::Rgb {
            r: rgb.r,
            g: rgb.g,
            b: rgb.b,
        }
    }
}

/// The length of `bytes` without the valid but unfinished UTF-8 sequence
/// it ends with, if any.
fn complete_utf8_len(bytes: &[u8]) -> usize {
    let len = bytes.len();
    let Some(start) = (len.saturating_sub(3)..len)
        .rev()
        .find(|&i| bytes[i] & 0xc0 != 0x80)
    else {
        return len;
    };
    match std::str::from_utf8(&bytes[start..]) {
        Err(e) if e.valid_up_to() == 0 && e.error_len().is_none() => start,
        _ => len,
    }
}

/// xterm's default 256-color palette.
pub fn xterm_color(i: u8) -> Rgb {
    const BASE: [(u8, u8, u8); 16] = [
        (0x00, 0x00, 0x00),
        (0xcd, 0x00, 0x00),
        (0x00, 0xcd, 0x00),
        (0xcd, 0xcd, 0x00),
        (0x00, 0x00, 0xee),
        (0xcd, 0x00, 0xcd),
        (0x00, 0xcd, 0xcd),
        (0xe5, 0xe5, 0xe5),
        (0x7f, 0x7f, 0x7f),
        (0xff, 0x00, 0x00),
        (0x00, 0xff, 0x00),
        (0xff, 0xff, 0x00),
        (0x5c, 0x5c, 0xff),
        (0xff, 0x00, 0xff),
        (0x00, 0xff, 0xff),
        (0xff, 0xff, 0xff),
    ];
    let (r, g, b) = match i {
        0..=15 => BASE[usize::from(i)],
        16..=231 => {
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            let n = i - 16;
            (level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
    };
    Rgb { r, g, b }
}

/// Watches the output for what `Term` doesn't report: OSC 7, 9, 133 and
/// 777, synchronized updates, and the sequences that clear scrollback or
/// switch screens.
#[derive(Default)]
struct SideScan {
    out: Vec<Output>,
    /// The byte just parsed ended a sequence that clears history, switches
    /// screens or is answered here.
    boundary: bool,
    /// The byte just parsed ended a reset (RIS).
    reset: bool,
    /// The last synchronized update start (`true`) or end seen.
    sync: Option<bool>,
    /// `(width, height)` of a cell in pixels, for `CSI 16 t`.
    cell_size: (u16, u16),
}

impl Perform for SideScan {
    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        let text = |p: &[u8]| cut(String::from_utf8_lossy(p).into_owned(), MAX_NOTIFY);
        let rest = |from: usize| text(&params[from.min(params.len())..].join(&b';'));
        match params {
            [b"7", url @ ..] => {
                if let Some(path) = file_url_path(&url.join(&b';')) {
                    self.out.push(Output::Meta(Meta::Cwd(path)));
                }
            }
            // OSC 9;4 is ConEmu's progress report, not a notification.
            [b"9", body, ..] if *body != b"4" => {
                self.out.push(Output::Effect(Effect::Notify {
                    title: String::new(),
                    body: rest(1),
                }));
            }
            [b"777", b"notify", title, ..] => {
                self.out.push(Output::Effect(Effect::Notify {
                    title: text(title),
                    body: rest(3),
                }));
            }
            [b"133", kind, status @ ..] if kind.first() == Some(&b'D') => {
                let status = status
                    .first()
                    .and_then(|s| std::str::from_utf8(s).ok()?.parse().ok());
                self.out
                    .push(Output::Meta(Meta::CommandFinished { status }));
            }
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, c: char) {
        let first = params.iter().next().and_then(|p| p.first().copied());
        let switches_screen = intermediates == b"?"
            && matches!(c, 'h' | 'l')
            && params
                .iter()
                .any(|p| matches!(p.first(), Some(47 | 1047 | 1049)));
        if (c == 'J' && intermediates.is_empty() && first == Some(3)) || switches_screen {
            self.boundary = true;
        }
        // The boundary orders the answer after those to queries before it.
        if c == 't' && !ignore && intermediates.is_empty() && params.iter().eq([&[16][..]]) {
            self.boundary = true;
            let (width, height) = self.cell_size;
            let reply = format!("\x1b[6;{height};{width}t");
            self.out.push(Output::Reply(reply.into_bytes()));
        }
        if intermediates == b"?"
            && matches!(c, 'h' | 'l')
            && params.iter().any(|p| p.first() == Some(&2026))
        {
            self.sync = Some(c == 'h');
            // The screen is frozen as an update finds it, and published
            // as it leaves it.
            self.boundary = true;
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if byte == b'c' && intermediates.is_empty() {
            self.boundary = true;
            self.reset = true;
        }
    }

    fn terminated(&self) -> bool {
        self.boundary
    }
}

/// The path of a `file://host/path` URL naming a local directory,
/// percent-decoded: its host is empty, `localhost` or this host's name.
/// `None` for another host's path, or one that isn't UTF-8 or holds a NUL.
fn file_url_path(url: &[u8]) -> Option<String> {
    let rest = url.strip_prefix(b"file://")?;
    let slash = rest.iter().position(|&b| b == b'/')?;
    if !is_local_host(std::str::from_utf8(&rest[..slash]).ok()?) {
        return None;
    }
    let bytes = &rest[slash..];
    let mut decoded = Vec::with_capacity(bytes.len().min(MAX_CWD));
    let mut i = 0;
    while i < bytes.len() {
        if decoded.len() == MAX_CWD {
            return None;
        }
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).and_then(|&b| hex(b)),
                bytes.get(i + 2).and_then(|&b| hex(b)),
            )
        {
            decoded.push((h * 16 + l) as u8);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    if decoded.contains(&0) {
        return None;
    }
    String::from_utf8(decoded).ok()
}

/// `text` cut to at most `max` bytes, on a character boundary.
fn cut(mut text: String, max: usize) -> String {
    text.truncate(text.floor_char_boundary(max));
    text
}

/// Whether a `file://` URL's `host` is this host: empty, `localhost`, or
/// this host's name, whole or up to its first dot, ignoring case.
fn is_local_host(host: &str) -> bool {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Some(name) = NAME.get_or_init(host_name) else {
        return false;
    };
    let short = |n: &str| n.split('.').next().unwrap_or(n).to_owned();
    host.eq_ignore_ascii_case(name) || host.eq_ignore_ascii_case(&short(name))
}

/// This host's name, as `gethostname` reports it.
fn host_name() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec())
        .ok()
        .filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(core: &mut Core, bytes: &[u8]) -> Vec<Output> {
        let mut out = Vec::new();
        core.feed(bytes, &mut out);
        out
    }

    fn replies(out: &[Output]) -> String {
        out.iter()
            .filter_map(|o| match o {
                Output::Reply(b) => Some(String::from_utf8_lossy(b).into_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn answers_queries() {
        let mut core = Core::new(20, 5);
        core.set_theme(Theme {
            fg: Rgb { r: 1, g: 2, b: 3 },
            bg: Rgb {
                r: 0x12,
                g: 0x34,
                b: 0x56,
            },
            cursor: Rgb { r: 7, g: 8, b: 9 },
            ansi: None,
        });
        let out = feed(
            &mut core,
            b"ab\x1b[6n\x1b[5n\x1b[c\x1b]11;?\x07\x1b]10;?\x1b\\",
        );
        assert_eq!(
            replies(&out),
            "\x1b[1;3R\x1b[0n\x1b[?6c\x1b]11;rgb:1212/3434/5656\x07\x1b]10;rgb:0101/0202/0303\x1b\\"
        );
        // An override set by the program wins over the theme.
        let out = feed(&mut core, b"\x1b]11;#ffffff\x07\x1b]11;?\x07\x1b]12;?\x07");
        assert_eq!(
            replies(&out),
            "\x1b]11;rgb:ffff/ffff/ffff\x07\x1b]12;rgb:0707/0808/0909\x07"
        );
        let out = feed(&mut core, b"\x1b[>1u\x1b[?u\x1b[18t");
        assert_eq!(replies(&out), "\x1b[?1u\x1b[8;5;20t");
        // Pixel sizes, answered in order whichever parser handles them.
        core.set_cell_size(9, 17);
        let out = feed(&mut core, b"\x1b[16t\x1b[14t\x1b[16t");
        assert_eq!(replies(&out), "\x1b[6;17;9t\x1b[4;85;180t\x1b[6;17;9t");
        // A character split across reads, or across slices, doesn't take
        // the escape after it along.
        feed(&mut core, b"\xc3");
        let out = feed(&mut core, b"\xa9\x1b\xff[16t");
        assert_eq!(replies(&out), "\x1b[6;17;9t");
        let mut bytes = vec![b'a'; SLICE - 1];
        bytes.extend_from_slice(b"\xc3\xa9\x1b\xff[16t");
        let out = feed(&mut core, &bytes);
        assert_eq!(replies(&out), "\x1b[6;17;9t");
    }

    #[test]
    fn palette_queries_answer_the_theme_ansi_colors() {
        let mut core = Core::new(20, 5);
        let query = b"\x1b]4;1;?\x07\x1b]4;196;?\x07";
        // xterm's without a theme palette.
        let out = feed(&mut core, query);
        assert_eq!(
            replies(&out),
            "\x1b]4;1;rgb:cdcd/0000/0000\x07\x1b]4;196;rgb:ffff/0000/0000\x07"
        );
        let mut ansi = [Rgb::default(); 16];
        ansi[1] = Rgb {
            r: 0xcd,
            g: 0x31,
            b: 0x31,
        };
        core.set_theme(Theme {
            ansi: Some(ansi),
            ..Theme::default()
        });
        let out = feed(&mut core, query);
        assert_eq!(
            replies(&out),
            "\x1b]4;1;rgb:cdcd/3131/3131\x07\x1b]4;196;rgb:ffff/0000/0000\x07"
        );
        // A program's own setting still wins.
        let out = feed(&mut core, b"\x1b]4;1;#010203\x07\x1b]4;1;?\x07");
        assert_eq!(replies(&out), "\x1b]4;1;rgb:0101/0202/0303\x07");
    }

    #[test]
    fn long_titles_are_cut() {
        let mut core = Core::new(10, 2);
        let title = "é".repeat(MAX_TITLE);
        let out = feed(&mut core, format!("\x1b]2;{title}\x07").as_bytes());
        assert_eq!(core.title().len(), MAX_TITLE);
        assert!(title.starts_with(core.title()));
        assert_eq!(out, [Output::Meta(Meta::Title(core.title().to_owned()))]);
    }

    #[test]
    fn reports_effects_and_meta() {
        let mut core = Core::new(20, 5);
        let out = feed(
            &mut core,
            b"\x07\x1b]52;c;aGk=\x07\x1b]0;hello\x07\x1b]7;file:///tmp/a%20b\x07\
              \x1b]9;done\x07\x1b]9;4;1;50\x07\x1b]777;notify;T;B;C\x07\x1b]133;D;2\x07",
        );
        assert_eq!(
            out,
            [
                Output::Effect(Effect::Bell),
                Output::Meta(Meta::Bell { seq: 1 }),
                Output::Effect(Effect::Clipboard("hi".into())),
                Output::Meta(Meta::Title("hello".into())),
                Output::Meta(Meta::Cwd("/tmp/a b".into())),
                Output::Effect(Effect::Notify {
                    title: String::new(),
                    body: "done".into()
                }),
                Output::Effect(Effect::Notify {
                    title: "T".into(),
                    body: "B;C".into()
                }),
                Output::Meta(Meta::CommandFinished { status: Some(2) }),
            ]
        );
    }

    /// Payloads too large for one wire event are dropped or cut, and what
    /// follows them still arrives.
    #[test]
    fn long_osc_payloads_are_bounded() {
        let mut core = Core::new(20, 5);
        let clipboard = |out: &[Output]| -> Vec<usize> {
            (out.iter())
                .filter_map(|o| match o {
                    Output::Effect(Effect::Clipboard(t)) => Some(t.len()),
                    _ => None,
                })
                .collect()
        };
        // `len` bytes of text: "YWFh" is "aaa", "YQ==" "a", "YWE=" "aa".
        let osc52 = |len: usize| {
            let tail = ["", "YQ==", "YWE="][len % 3];
            format!("\x1b]52;c;{}{tail}\x07", "YWFh".repeat(len / 3))
        };
        let out = feed(&mut core, osc52(MAX_CLIPBOARD).as_bytes());
        assert_eq!(clipboard(&out), [MAX_CLIPBOARD]);
        let over = format!("{}\x1b]52;c;aGk=\x07", osc52(MAX_CLIPBOARD + 1));
        assert_eq!(clipboard(&feed(&mut core, over.as_bytes())), [2]);

        // A directory is measured decoded: `%41` is one byte.
        let dir = |len: usize| format!("/{}", "A".repeat(len - 1));
        let osc7 = |len: usize| format!("\x1b]7;file://{}\x07", dir(len).replace('A', "%41"));
        let out = feed(&mut core, osc7(MAX_CWD).as_bytes());
        assert_eq!(out, [Output::Meta(Meta::Cwd(dir(MAX_CWD)))]);
        let out = feed(
            &mut core,
            format!("{}\x1b]7;file:///b\x07", osc7(MAX_CWD + 1)).as_bytes(),
        );
        assert_eq!(out, [Output::Meta(Meta::Cwd("/b".into()))]);

        // The limit falls inside an `é`, and a field separator follows it.
        let title = format!("{}é", "a".repeat(MAX_NOTIFY - 1));
        let long = format!("{title};x");
        let cut = &long[..MAX_NOTIFY - 1];
        let out = feed(
            &mut core,
            format!("\x1b]9;{long}\x07\x1b]777;notify;{title};{long}\x07").as_bytes(),
        );
        assert_eq!(
            out,
            [
                Output::Effect(Effect::Notify {
                    title: String::new(),
                    body: cut.into()
                }),
                Output::Effect(Effect::Notify {
                    title: cut.into(),
                    body: cut.into()
                }),
            ]
        );
    }

    /// A character split across reads is printed once, and so is the one
    /// after it.
    #[test]
    fn characters_split_across_reads_are_kept() {
        let text = |core: &Core| -> String {
            let grid = core.term().grid();
            (0..grid.columns())
                .map(|c| {
                    &grid[alacritty_terminal::index::Line(0)][alacritty_terminal::index::Column(c)]
                })
                .filter(|cell| {
                    !cell
                        .flags
                        .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER)
                })
                .map(|cell| {
                    let mut s = cell.c.to_string();
                    s.extend(cell.zerowidth().unwrap_or_default());
                    s
                })
                .collect::<String>()
                .trim_end()
                .to_owned()
        };
        let whole = "e\u{301}e\u{301}x世界\u{1F600}y";
        let bytes = whole.as_bytes();
        for cut in 1..bytes.len() {
            let mut core = Core::new(20, 2);
            feed(&mut core, &bytes[..cut]);
            feed(&mut core, &bytes[cut..]);
            assert_eq!(text(&core), whole, "cut at {cut}");
        }
        // A sequence cut short by other bytes is still replaced, and
        // invalid bytes are replaced as they arrive.
        let mut core = Core::new(20, 2);
        feed(&mut core, b"a\xe4");
        feed(&mut core, b"b");
        assert_eq!(text(&core), "a\u{FFFD}b");
        for invalid in [&b"\xff"[..], b"\xc0", b"\xe0\x80"] {
            let mut core = Core::new(20, 2);
            feed(&mut core, invalid);
            assert!(text(&core).starts_with('\u{FFFD}'), "{invalid:?}");
        }
    }

    #[test]
    fn numbers_history_lines_across_eviction_and_clears() {
        let mut core = Core::new(10, 3);
        let line = |n: usize| format!("{n}\r\n");
        let text: String = (0..HISTORY + 50).map(line).collect();
        feed(&mut core, text.as_bytes());
        // Lines 0..=HISTORY+49 were written and the cursor sits on an empty
        // last row, so two of them are on screen and the rest in history.
        let grid = core.term().grid();
        assert_eq!(grid.history_size(), HISTORY);
        assert_eq!(core.history_start(), (HISTORY + 50 - 2 - HISTORY) as u64);
        // A clear and new lines in one write: the cleared lines are gone
        // and the new ones continue the numbering.
        feed(&mut core, b"\x1b[3Ja\r\nb\r\n");
        assert_eq!(core.term().grid().history_size(), 2);
        assert_eq!(core.history_start(), (HISTORY + 48) as u64);
    }

    #[test]
    fn synchronized_updates_hold_the_revision_and_keep_the_count() {
        let mut core = Core::new(10, 3);
        feed(&mut core, b"1\r\n2\r\n3\r\n4\r\n");
        let (start, rev) = (core.history_start(), core.rev());
        assert_eq!(core.term().grid().history_size(), 2);
        // A full redraw that clears scrollback and writes as many lines
        // back, as some programs do on every update, after output that
        // isn't part of it.
        feed(
            &mut core,
            b"5\x1b[?2026h\x1b[2J\x1b[3J\x1b[Ha\r\nb\r\nc\r\nd\r\n",
        );
        assert_eq!(core.rev(), rev, "held until the update ends");
        assert!(core.sync_deadline().is_some());
        // Nothing rendered the published revision: the screen the update
        // found is kept for it.
        let frozen = core.frozen().expect("the screen the update found");
        assert_eq!(texts(&frozen), ["3", "4", "5"]);
        assert_eq!(frozen.rev, rev);
        feed(&mut core, b"e\x1b[?2026l");
        assert!(core.rev() > rev);
        assert!(core.sync_deadline().is_none());
        assert!(core.frozen().is_none());
        // The cleared lines' numbers are not reused: 2J scrolled the
        // screen's three lines into history, and 3J cleared all five.
        assert_eq!(core.term().grid().history_size(), 2);
        assert_eq!(core.history_start(), start + 5);
        // An update that never ends is shown once it times out.
        let rev = core.rev();
        feed(&mut core, b"\x1b[?2026hf");
        assert_eq!(core.rev(), rev);
        core.stop_sync();
        assert_eq!(core.rev(), rev + 1);
        assert!(core.frozen().is_none());
        // Resizing to the same size changes nothing.
        let start = core.history_start();
        core.resize(10, 3);
        assert_eq!((core.history_start(), core.rev()), (start, rev + 1));
    }

    #[test]
    fn back_to_back_synchronized_updates_each_show_whole() {
        // However the output is split into reads, while the second update
        // is drawn the first is what clients get.
        let stream = b"\x1b[?2026hA\x1b[?2026l\x1b[?2026hB";
        for split in 0..=stream.len() {
            let mut core = Core::new(10, 3);
            feed(&mut core, &stream[..split]);
            feed(&mut core, &stream[split..]);
            let shown = core
                .frozen()
                .unwrap_or_else(|| Arc::new(Snapshot::of(&mut core)));
            assert_eq!(texts(&shown), ["A", "", ""], "split at {split}");
            assert!(core.sync_deadline().is_some());
        }
    }

    #[test]
    fn an_update_over_a_rendered_screen_keeps_that_rendering() {
        let mut core = Core::new(10, 3);
        feed(&mut core, b"x");
        let rendered = Snapshot::of(&mut core);
        feed(&mut core, b"\x1b[?2026hy");
        // Clients have the revision rendered: nothing is rendered again.
        assert!(core.frozen().is_none());
        assert_eq!(core.rev(), rendered.rev);
        // A resize shows the update as it is.
        core.resize(12, 3);
        assert!(core.sync_deadline().is_none());
        assert!(core.rev() > rendered.rev);
    }

    fn texts(snap: &Snapshot) -> Vec<String> {
        snap.rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn only_a_local_file_url_is_a_directory() {
        let host = host_name().unwrap();
        let short = host.split('.').next().unwrap().to_uppercase();
        for (url, want) in [
            ("file:///a%20b/c", Some("/a b/c")),
            ("file://localhost/a", Some("/a")),
            (&format!("file://{host}/a"), Some("/a")),
            (&format!("file://{short}/a"), Some("/a")),
            ("file://elsewhere.invalid/a", None),
            ("file:///a%00b", None),
            ("file:///a%ff", None),
            ("file://", None),
            ("http:///a", None),
        ] {
            assert_eq!(file_url_path(url.as_bytes()).as_deref(), want, "{url}");
        }
        assert_eq!(file_url_path(b"file:///a\xff"), None);
    }
}
