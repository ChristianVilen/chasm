//! Renders the terminal into protocol rows and computes each client's
//! frames: a full frame on attach, resync or resize, then the rows that
//! changed since the last frame that client got.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use alacritty_terminal::grid::{Dimensions, Row as GridRow};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell as TermCell, Flags};
use alacritty_terminal::vte::ansi::{self, CursorShape as TermCursorShape};
use chasm_shim_protocol::{
    Cell, Color, Cursor, CursorShape, Event, Frame, NamedColor, Rgb, Row, Width,
};

use crate::vt::Core;

/// Most rows one `GetRows` answer carries.
pub const MAX_GET_ROWS: u32 = 1000;
/// Most cells one frame or `GetRows` answer carries: the screen size limit.
/// Every message within it fits `MAX_FRAME_LEN`.
pub const MAX_CELLS: usize = 100_000;
/// Most combining characters a cell carries; more are dropped.
const MAX_COMBINING: usize = 15;

/// The terminal as of one revision, shared by every client's writer.
#[derive(Debug)]
pub struct Snapshot {
    pub rev: u64,
    pub size: (u16, u16),
    pub cursor: Cursor,
    pub alt_screen: bool,
    pub history_len: u64,
    pub history_start: u64,
    pub rows: Vec<Row>,
    pub hashes: Vec<u64>,
    pub palette: BTreeMap<u8, Rgb>,
    pub title: String,
}

impl Snapshot {
    pub fn of(core: &Core) -> Self {
        let term = core.term();
        let grid = term.grid();
        let (cols, lines) = (grid.columns(), grid.screen_lines());
        let rows: Vec<Row> = (0..lines)
            .map(|i| render_row(&grid[Line(i as i32)], cols))
            .collect();
        let hashes = rows.iter().map(hash).collect();
        let style = term.cursor_style();
        let point = grid.cursor.point;
        let cursor = Cursor {
            col: point.column.0 as u16,
            row: point.line.0.max(0) as u16,
            shape: match style.shape {
                TermCursorShape::Underline => CursorShape::Underline,
                TermCursorShape::Beam => CursorShape::Beam,
                TermCursorShape::HollowBlock => CursorShape::HollowBlock,
                TermCursorShape::Block | TermCursorShape::Hidden => CursorShape::Block,
            },
            visible: term.mode().contains(TermMode::SHOW_CURSOR)
                && style.shape != TermCursorShape::Hidden,
        };
        let colors = term.colors();
        let palette = (0..=255u8)
            .filter_map(|i| {
                colors[usize::from(i)].map(|c| {
                    (
                        i,
                        Rgb {
                            r: c.r,
                            g: c.g,
                            b: c.b,
                        },
                    )
                })
            })
            .collect();
        Self {
            rev: core.rev(),
            size: (cols as u16, lines as u16),
            cursor,
            alt_screen: term.mode().contains(TermMode::ALT_SCREEN),
            history_len: grid.history_size() as u64,
            history_start: core.history_start(),
            rows,
            hashes,
            palette,
            title: core.title().to_owned(),
        }
    }
}

fn hash(row: &Row) -> u64 {
    let mut hasher = DefaultHasher::new();
    row.hash(&mut hasher);
    hasher.finish()
}

/// What one client was last sent.
#[derive(Default)]
pub struct ClientFrames {
    /// Frames sent on the connection, the last one's `rev`.
    rev: u64,
    sent: Option<Sent>,
}

struct Sent {
    stream_gen: u64,
    size: (u16, u16),
    cursor: Cursor,
    alt_screen: bool,
    history_len: u64,
    history_start: u64,
    hashes: Vec<u64>,
    palette: BTreeMap<u8, Rgb>,
    title: String,
}

impl ClientFrames {
    /// Forgets what was sent, so the next frame is full.
    pub fn resync(&mut self) {
        self.sent = None;
    }

    /// The frame that brings this client to `snap`, or `None` if it is
    /// there already. A full frame takes its `stream_gen` from `next_gen`.
    /// The caller sends the frame or drops the connection.
    pub fn frame(&mut self, snap: &Snapshot, next_gen: impl FnOnce() -> u64) -> Option<Frame> {
        let full = match &self.sent {
            None => true,
            Some(sent) => {
                sent.size != snap.size || sent.palette.keys().any(|k| !snap.palette.contains_key(k))
            }
        };
        let frame = if full {
            Frame {
                stream_gen: next_gen(),
                rev: self.rev + 1,
                full: true,
                size: snap.size,
                cursor: snap.cursor,
                alt_screen: snap.alt_screen,
                history_len: snap.history_len,
                rows: (0..).zip(snap.rows.iter().cloned()).collect(),
                palette: Some(snap.palette.iter().map(|(&i, &c)| (i, c)).collect()),
                title: Some(snap.title.clone()),
                history_start: snap.history_start,
                history_gen: None,
                modes: None,
                palette_resets: Vec::new(),
                default_colors: None,
                links: Vec::new(),
            }
        } else {
            let sent = self.sent.as_ref().expect("checked above");
            let rows: Vec<(u16, Row)> = (0..)
                .zip(&snap.rows)
                .zip(snap.hashes.iter().zip(&sent.hashes))
                .filter(|(_, (new, old))| new != old)
                .map(|((i, row), _)| (i, row.clone()))
                .collect();
            let palette: Vec<(u8, Rgb)> = snap
                .palette
                .iter()
                .filter(|(i, c)| sent.palette.get(i) != Some(c))
                .map(|(&i, &c)| (i, c))
                .collect();
            let title = (snap.title != sent.title).then(|| snap.title.clone());
            if rows.is_empty()
                && palette.is_empty()
                && title.is_none()
                && snap.cursor == sent.cursor
                && snap.alt_screen == sent.alt_screen
                && snap.history_len == sent.history_len
                && snap.history_start == sent.history_start
            {
                return None;
            }
            Frame {
                stream_gen: sent.stream_gen,
                rev: self.rev + 1,
                full: false,
                size: snap.size,
                cursor: snap.cursor,
                alt_screen: snap.alt_screen,
                history_len: snap.history_len,
                rows,
                palette: (!palette.is_empty()).then_some(palette),
                title,
                history_start: snap.history_start,
                history_gen: None,
                modes: None,
                palette_resets: Vec::new(),
                default_colors: None,
                links: Vec::new(),
            }
        };
        self.rev = frame.rev;
        self.sent = Some(Sent {
            stream_gen: frame.stream_gen,
            size: snap.size,
            cursor: snap.cursor,
            alt_screen: snap.alt_screen,
            history_len: snap.history_len,
            history_start: snap.history_start,
            hashes: snap.hashes.clone(),
            palette: snap.palette.clone(),
            title: snap.title.clone(),
        });
        Some(frame)
    }
}

/// Answers `GetRows`: lines by absolute number, from the oldest scrollback
/// line through the viewport. On the alternate screen, which has no
/// scrollback of its own, no rows are returned.
pub fn get_rows(core: &Core, from_abs_line: u64, count: u32) -> Event {
    let grid = core.term().grid();
    let start = core.history_start();
    let history = grid.history_size() as u64;
    let end = start + history + grid.screen_lines() as u64;
    let alt = core.term().mode().contains(TermMode::ALT_SCREEN);
    let cols = grid.columns();
    let count = count.min(MAX_GET_ROWS).min((MAX_CELLS / cols) as u32);
    let from = from_abs_line.clamp(start, end);
    let to = if alt {
        from
    } else {
        from.saturating_add(u64::from(count)).min(end)
    };
    let rows = (from..to)
        .map(|abs| {
            let line = Line((abs - start) as i32 - history as i32);
            render_row(&grid[line], cols)
        })
        .collect();
    Event::Rows {
        from_abs_line: from,
        evicted_before: start,
        rows,
        history_gen: None,
        links: Vec::new(),
    }
}

fn render_row(row: &GridRow<TermCell>, cols: usize) -> Row {
    let cells = (0..cols).map(|c| render_cell(&row[Column(c)])).collect();
    Row {
        wrapped: cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE),
        cells,
    }
}

fn render_cell(cell: &TermCell) -> Cell {
    let flags = cell.flags;
    let (width, text) = if flags.contains(Flags::WIDE_CHAR_SPACER) {
        (Width::Spacer, String::new())
    } else if flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
        (Width::Single, " ".to_owned())
    } else {
        let mut text = String::from(cell.c);
        let combining = cell.zerowidth().unwrap_or_default();
        text.extend(combining.iter().take(MAX_COMBINING));
        let width = if flags.contains(Flags::WIDE_CHAR) {
            Width::Wide
        } else {
            Width::Single
        };
        (width, text)
    };
    const FLAGS: [(Flags, u16); 11] = [
        (Flags::BOLD, Cell::FLAG_BOLD),
        (Flags::DIM, Cell::FLAG_DIM),
        (Flags::ITALIC, Cell::FLAG_ITALIC),
        (Flags::UNDERLINE, Cell::FLAG_UNDERLINE),
        (Flags::DOUBLE_UNDERLINE, Cell::FLAG_DOUBLE_UNDERLINE),
        (Flags::UNDERCURL, Cell::FLAG_UNDERCURL),
        (Flags::DOTTED_UNDERLINE, Cell::FLAG_DOTTED_UNDERLINE),
        (Flags::DASHED_UNDERLINE, Cell::FLAG_DASHED_UNDERLINE),
        (Flags::INVERSE, Cell::FLAG_INVERSE),
        (Flags::HIDDEN, Cell::FLAG_HIDDEN),
        (Flags::STRIKEOUT, Cell::FLAG_STRIKEOUT),
    ];
    let bits = FLAGS
        .iter()
        .filter(|(f, _)| flags.contains(*f))
        .fold(0, |acc, (_, bit)| acc | bit);
    Cell {
        text: text.into(),
        width,
        fg: color(cell.fg),
        bg: color(cell.bg),
        underline: cell.underline_color().map(color),
        flags: bits,
        // Hyperlinks need a URI table the protocol doesn't have yet.
        link: None,
    }
}

fn color(color: ansi::Color) -> Color {
    use ansi::NamedColor as N;
    match color {
        ansi::Color::Spec(c) => Color::Rgb(Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }),
        ansi::Color::Indexed(i) => Color::Indexed(i),
        ansi::Color::Named(n) if (n as usize) < 16 => Color::Indexed(n as u8),
        ansi::Color::Named(n) => Color::Named(match n {
            N::Background => NamedColor::Background,
            N::Cursor => NamedColor::Cursor,
            N::BrightForeground => NamedColor::BrightForeground,
            N::DimForeground => NamedColor::DimForeground,
            N::DimBlack => NamedColor::DimBlack,
            N::DimRed => NamedColor::DimRed,
            N::DimGreen => NamedColor::DimGreen,
            N::DimYellow => NamedColor::DimYellow,
            N::DimBlue => NamedColor::DimBlue,
            N::DimMagenta => NamedColor::DimMagenta,
            N::DimCyan => NamedColor::DimCyan,
            N::DimWhite => NamedColor::DimWhite,
            _ => NamedColor::Foreground,
        }),
    }
}

#[cfg(test)]
mod tests {
    use chasm_shim_protocol::{InputEvent, Key, Modes, Mods, Screen};

    use super::*;
    use crate::encode::encode;
    use crate::vt::Output;

    /// SplitMix64, so runs replay from their seed without a dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.below(100) < percent
        }

        fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[self.below(items.len() as u64) as usize]
        }
    }

    #[derive(Clone, Debug)]
    enum Op {
        Bytes(Vec<u8>),
        Resize(u16, u16),
    }

    fn op(rng: &mut Rng) -> Op {
        let n = |rng: &mut Rng, max| 1 + rng.below(max);
        let s = match rng.below(16) {
            0..=2 => rng
                .pick(&[
                    "hello ",
                    "wörld",
                    "世界",
                    "e\u{301}",
                    "abcdefghij",
                    "x",
                    "  ",
                ])
                .to_owned(),
            3 => rng.pick(&["\r\n", "\n", "\r", "\t", "\x08"]).to_owned(),
            4 => "\n".repeat(n(rng, 30) as usize),
            5 => format!("\x1b[{};{}H", n(rng, 30), n(rng, 90)),
            6 => rng
                .pick(&["\x1b[J", "\x1b[2J", "\x1b[K", "\x1b[1K", "\x1b[3J"])
                .to_owned(),
            7 => format!(
                "\x1b[{}{}",
                n(rng, 4),
                rng.pick(&["L", "M", "@", "P", "S", "T", "X"])
            ),
            8 => match rng.below(5) {
                0 => format!("\x1b[38;5;{}m", rng.below(256)),
                1 => format!("\x1b[48;2;{};{};{}m", rng.below(256), rng.below(256), 7),
                2 => "\x1b[4:3;58;5;9m".to_owned(),
                _ => rng
                    .pick(&["\x1b[0m", "\x1b[1;31m", "\x1b[7;2m", "\x1b[3;9m"])
                    .to_owned(),
            },
            9 => format!("\x1b[{};{}r", n(rng, 5), 5 + n(rng, 25)),
            10 => rng
                .pick(&[
                    "\x1b[r", "\x1bD", "\x1bM", "\x1bE", "\x1b7", "\x1b8", "\x1b[s", "\x1b[u",
                ])
                .to_owned(),
            11 => rng
                .pick(&[
                    "\x1b[?1049h",
                    "\x1b[?1049l",
                    "\x1b[?47h",
                    "\x1b[?47l",
                    "\x1b[?1047h",
                    "\x1b[?1047l",
                    "\x1b[?2026h",
                    "\x1b[?2026l",
                ])
                .to_owned(),
            12 => match rng.below(3) {
                0 => format!("\x1b[>{}u", rng.below(32)),
                1 => format!("\x1b[<{}u", n(rng, 2)),
                _ => format!("\x1b[={};{}u", rng.below(32), n(rng, 3)),
            },
            13 => match rng.below(4) {
                0 => format!(
                    "\x1b]4;{};rgb:{:02x}/22/33\x07",
                    rng.below(256),
                    rng.below(256)
                ),
                1 => format!("\x1b]104;{}\x07", rng.below(256)),
                2 => "\x1b]104\x07".to_owned(),
                _ => format!("\x1b]0;title {}\x07", rng.below(5)),
            },
            14 => rng
                .pick(&[
                    "\x1b[?25l",
                    "\x1b[?25h",
                    "\x1b[5 q",
                    "\x1b[2 q",
                    "\x1b[?1h",
                    "\x1b[?1l",
                    "\x1b[?2004h",
                    "\x1b[?7l",
                    "\x1b[?7h",
                    "\x1b[?6h",
                    "\x1b[?6l",
                ])
                .to_owned(),
            _ => return Op::Resize(2 + rng.below(90) as u16, 1 + rng.below(30) as u16),
        };
        Op::Bytes(s.into_bytes())
    }

    /// A client fed through [`ClientFrames`], like a writer thread does.
    struct Client {
        frames: ClientFrames,
        screen: Option<Screen>,
    }

    impl Client {
        fn new() -> Self {
            Self {
                frames: ClientFrames::default(),
                screen: None,
            }
        }

        fn flush(&mut self, core: &Core, next_gen: &mut u64) {
            let snap = Snapshot::of(core);
            let Some(frame) = self.frames.frame(&snap, || {
                *next_gen += 1;
                *next_gen
            }) else {
                return;
            };
            match &mut self.screen {
                Some(screen) => screen.apply(&frame).expect("frame follows the last one"),
                None => self.screen = Some(Screen::from_full(&frame).expect("first frame is full")),
            }
        }

        /// The screen without the per-connection counters.
        fn state(&self) -> Screen {
            let mut screen = self.screen.clone().expect("attached");
            screen.stream_gen = 0;
            screen.rev = 0;
            screen
        }
    }

    /// Asserts two screens are equal, naming what differs.
    fn assert_same(x: &Screen, y: &Screen, ctx: &str) {
        if x == y {
            return;
        }
        let mut diffs = Vec::new();
        macro_rules! field {
            ($($f:ident),*) => {$(
                if x.$f != y.$f {
                    diffs.push(format!("{}: {:?} != {:?}", stringify!($f), x.$f, y.$f));
                }
            )*};
        }
        field!(
            size,
            cursor,
            alt_screen,
            history_len,
            history_start,
            palette,
            title
        );
        for (i, (r1, r2)) in x.rows.iter().zip(&y.rows).enumerate() {
            if r1 != r2 {
                let detail = if x.row_text(i) == y.row_text(i) {
                    format!("{r1:?}\n  vs {r2:?}")
                } else {
                    format!("{:?} != {:?}", x.row_text(i), y.row_text(i))
                };
                diffs.push(format!("row {i}: {detail}"));
            }
        }
        panic!("{ctx}:\n{}", diffs.join("\n"));
    }

    fn apply(core: &mut Core, op: &Op) {
        match op {
            Op::Bytes(b) => core.feed(b, &mut Vec::<Output>::new()),
            Op::Resize(c, r) => core.resize(*c, *r),
        }
    }

    /// Keys whose bytes depend on the cursor and kitty keyboard modes.
    fn probe(core: &Core) -> Vec<Vec<u8>> {
        let key =
            |key, mods, text: Option<&str>| InputEvent::key(key, Mods(mods), text.map(Into::into));
        [
            key(Key::Escape, 0, None),
            key(Key::Char("a".into()), 0, Some("a")),
            key(Key::Char("a".into()), Mods::CTRL, None),
            key(Key::Enter, Mods::SHIFT, None),
            key(Key::Up, 0, None),
        ]
        .iter()
        .map(|e| encode(e, core.mode()))
        .collect()
    }

    fn run(seed: u64) {
        let mut rng = Rng(seed);
        let len = 50 + rng.below(250) as usize;
        let ops: Vec<Op> = (0..len).map(|_| op(&mut rng)).collect();
        let cut = rng.below(len as u64 + 1) as usize;
        let mut next_gen = 0;

        // Uninterrupted: client A watches from the start.
        let mut whole = Core::new(80, 24);
        let mut a = Client::new();
        a.flush(&whole, &mut next_gen);
        for op in &ops {
            apply(&mut whole, op);
            if rng.chance(40) {
                a.flush(&whole, &mut next_gen);
            }
        }
        a.flush(&whole, &mut next_gen);

        // Interrupted: the same output in other chunks, with client B
        // attaching after the prefix.
        let mut split = Core::new(80, 24);
        let mut b = Client::new();
        let mut pending: Vec<u8> = Vec::new();
        let feed_split = |core: &mut Core, bytes: &mut Vec<u8>, rng: &mut Rng| {
            while !bytes.is_empty() {
                let n = (1 + rng.below(bytes.len() as u64)) as usize;
                core.feed(&bytes[..n], &mut Vec::new());
                bytes.drain(..n);
            }
        };
        for (i, op) in ops.iter().enumerate() {
            if i == cut {
                feed_split(&mut split, &mut pending, &mut rng);
                b.flush(&split, &mut next_gen);
            }
            match op {
                Op::Bytes(bytes) => pending.extend(bytes),
                Op::Resize(..) => {
                    feed_split(&mut split, &mut pending, &mut rng);
                    apply(&mut split, op);
                }
            }
            if i >= cut && rng.chance(30) {
                feed_split(&mut split, &mut pending, &mut rng);
                b.flush(&split, &mut next_gen);
            }
        }
        feed_split(&mut split, &mut pending, &mut rng);
        b.flush(&split, &mut next_gen);

        let mut fresh = Client::new();
        fresh.flush(&whole, &mut next_gen);
        let ctx = format!("seed {seed}, cut {cut} of {len}");
        assert_same(
            &a.state(),
            &fresh.state(),
            &format!("deltas drifted: {ctx}"),
        );
        assert_same(&a.state(), &b.state(), &ctx);
        assert_eq!(whole.mode(), split.mode(), "{ctx}");
        assert_eq!(probe(&whole), probe(&split), "{ctx}");
        let all = |core: &Core| get_rows(core, 0, MAX_GET_ROWS);
        assert_eq!(all(&whole), all(&split), "{ctx}");
    }

    #[test]
    fn continuation_matches_an_uninterrupted_run() {
        let seeds: Vec<u64> = match std::env::var("CHASM_PROP_SEED") {
            Ok(seed) => vec![seed.parse().expect("CHASM_PROP_SEED is a number")],
            Err(_) => (0..100).collect(),
        };
        for seed in seeds {
            run(seed);
        }
    }

    /// The property depends on these states surviving the attach; check
    /// each is reachable with fixed input, so the random runs can't miss
    /// them all.
    #[test]
    fn attach_sees_alt_screen_saved_cursor_and_kitty_flags() {
        let mut core = Core::new(20, 5);
        let mut gen_ = 0;
        core.feed(
            b"one\x1b[3;4H\x1b7\x1b[?1049h\x1b[>1u\x1b[?1hALT",
            &mut Vec::new(),
        );
        let mut late = Client::new();
        late.flush(&core, &mut gen_);
        let screen = late.state();
        assert!(screen.alt_screen);
        assert_eq!(screen.row_text(2), "   ALT");
        assert_eq!(probe(&core)[0], b"\x1b[27u");
        assert_eq!(probe(&core)[4], b"\x1bOA");
        core.feed(b"\x1b[?1049l\x1b8X", &mut Vec::new());
        late.flush(&core, &mut gen_);
        let screen = late.state();
        assert!(!screen.alt_screen);
        assert_eq!(screen.row_text(0), "one");
        assert_eq!(screen.row_text(2), "   X");
        // Leaving the alternate screen restores the main screen's flags.
        assert_eq!(probe(&core)[0], b"\x1b");
    }

    #[test]
    fn resize_and_resync_send_full_frames_with_new_generations() {
        let mut core = Core::new(20, 5);
        let mut gen_ = 0;
        let mut client = Client::new();
        client.flush(&core, &mut gen_);
        core.feed(b"hi", &mut Vec::new());
        let snap = Snapshot::of(&core);
        let delta = client.frames.frame(&snap, || unreachable!()).unwrap();
        assert!(!delta.full);
        assert_eq!(delta.rows.len(), 1);
        assert!(client.frames.frame(&snap, || unreachable!()).is_none());
        core.resize(30, 6);
        let full = client.frames.frame(&Snapshot::of(&core), || 7).unwrap();
        assert!(full.full && full.stream_gen == 7 && full.size == (30, 6));
        client.frames.resync();
        let full = client.frames.frame(&Snapshot::of(&core), || 8).unwrap();
        assert!(full.full && full.stream_gen == 8);
    }

    #[test]
    fn a_screen_of_the_largest_cells_fits_one_message() {
        let mut core = Core::new(20, 5);
        let mut combined = String::from("\u{1F600}");
        combined.extend(std::iter::repeat_n('\u{E0100}', 2 * MAX_COMBINING));
        let styled = "\x1b[1;2;3;4:3;5;7;8;9m\x1b[38;2;1;2;3m\x1b[48;2;4;5;6m\x1b[58;2;7;8;9m";
        core.feed(format!("{styled}{combined}").as_bytes(), &mut Vec::new());
        let cell = render_cell(&core.term().grid()[Line(0)][Column(0)]);
        assert_eq!(cell.text.chars().count(), 1 + MAX_COMBINING);
        assert!(matches!(cell.underline, Some(Color::Rgb(_))));
        let cols = 1000;
        let row = Row {
            wrapped: true,
            cells: vec![cell; cols],
        };
        let frame = Frame {
            stream_gen: u64::MAX,
            rev: u64::MAX,
            full: true,
            size: (cols as u16, (MAX_CELLS / cols) as u16),
            cursor: Snapshot::of(&core).cursor,
            alt_screen: false,
            history_len: u64::MAX,
            rows: (0..MAX_CELLS / cols)
                .map(|i| (i as u16, row.clone()))
                .collect(),
            palette: Some((0..=255).map(|i| (i, Rgb { r: i, g: i, b: i })).collect()),
            title: Some("t".repeat(4096)),
            history_start: u64::MAX,
            history_gen: Some(u64::MAX),
            modes: Some(Modes(u16::MAX)),
            palette_resets: Vec::new(),
            default_colors: None,
            links: Vec::new(),
        };
        let len = chasm_shim_protocol::encode_msg(&Event::Frame(Box::new(frame)))
            .unwrap()
            .len();
        assert!(len < chasm_shim_protocol::MAX_FRAME_LEN as usize, "{len}");
    }
}
