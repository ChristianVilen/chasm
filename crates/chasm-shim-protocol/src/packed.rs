//! The packed encoding of a frame's rows ([`Frame::packed`](crate::Frame::packed)), a byte string
//! far smaller and quicker to write and read than the rows as CBOR, where
//! every cell is a map with named fields.
//!
//! The encoding is a sequence of rows. Each is its index as a varint (LEB128),
//! a byte that is 1 when it wraps and 0 otherwise, its cell count as a
//! varint, and then its cells. Cells are written in a running style that
//! starts as the default style (theme colors, no underline color, no flags,
//! no link) at each row, and each cell is one of:
//!
//! - `0x20..=0x7e`: a single-width cell whose text is that ASCII character,
//!   in the running style;
//! - `0x00` followed by a style (which becomes the running style), and
//!   then the cell itself in one of the other forms;
//! - `0x01`, `0x02` or `0x03`: a single-width, wide or spacer cell whose
//!   text follows as a varint byte length and that many bytes of UTF-8;
//! - `0x04` followed by a varint count: that many more copies of the cell
//!   before it in the row.
//!
//! A style is its flags as a varint, the foreground and background colors,
//! the underline color (a byte 0 for none, or 1 and a color), and the link
//! (a varint 0 for none, or the link ID plus one). A color is a byte 0 and
//! a [`NamedColor`] index, 1 and a palette index, or 2 and three bytes of
//! red, green and blue.
//!
//! The format never changes; another one would come with a new
//! [`Features`](crate::Features) bit.

use compact_str::CompactString;

use crate::{Cell, Color, MAX_CELLS, MAX_COLS, MAX_ROWS, NamedColor, Rgb, Row, Width};

/// Longest cell text the decoder accepts, in bytes: a grapheme cluster
/// with many combining marks fits.
pub const MAX_TEXT: usize = 1024;

const STYLE: u8 = 0x00;
const SINGLE: u8 = 0x01;
const WIDE: u8 = 0x02;
const SPACER: u8 = 0x03;
const REPEAT: u8 = 0x04;

/// Bytes that aren't a packed row sequence, or describe more than a frame
/// can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackError;

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("malformed packed rows")
    }
}

impl std::error::Error for PackError {}

/// The style cells share in a packed row.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    fg: Color,
    bg: Color,
    underline: Option<Color>,
    flags: u16,
    link: Option<u32>,
}

impl Style {
    const DEFAULT: Self = Self {
        fg: Color::fg(),
        bg: Color::bg(),
        underline: None,
        flags: 0,
        link: None,
    };

    #[cfg(test)]
    fn of(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            underline: cell.underline,
            flags: cell.flags,
            link: cell.link,
        }
    }
}

/// Appends `rows`, by index, to `out`.
pub fn pack_rows<'a>(rows: impl IntoIterator<Item = (u16, &'a Row)>, out: &mut Vec<u8>) {
    for (index, row) in rows {
        // Destructured, so a field added to either type doesn't compile
        // until it is packed.
        let Row { wrapped, cells } = row;
        varint(out, u64::from(index));
        out.push(u8::from(*wrapped));
        varint(out, cells.len() as u64);
        let mut style = Style::DEFAULT;
        let mut prev: Option<&Cell> = None;
        let mut repeats = 0u64;
        for cell in cells {
            if prev == Some(cell) {
                repeats += 1;
                continue;
            }
            if let Some(prev) = prev {
                repeat(out, prev, repeats);
            }
            repeats = 0;
            let Cell {
                text,
                width,
                fg,
                bg,
                underline,
                flags,
                link,
            } = cell;
            let next = Style {
                fg: *fg,
                bg: *bg,
                underline: *underline,
                flags: *flags,
                link: *link,
            };
            if next != style {
                out.push(STYLE);
                pack_style(out, &next);
                style = next;
            }
            match (width, text.as_bytes()) {
                (Width::Single, &[b]) if (0x20..=0x7e).contains(&b) => out.push(b),
                (width, bytes) => {
                    out.push(match width {
                        Width::Single => SINGLE,
                        Width::Wide => WIDE,
                        Width::Spacer => SPACER,
                    });
                    varint(out, bytes.len() as u64);
                    out.extend_from_slice(bytes);
                }
            }
            prev = Some(cell);
        }
        if let Some(prev) = prev {
            repeat(out, prev, repeats);
        }
    }
}

/// Writes `count` more copies of `cell`, which was just written: as a
/// repeat, or as its byte again if that is shorter.
fn repeat(out: &mut Vec<u8>, cell: &Cell, count: u64) {
    match (count, cell.width, cell.text.as_bytes()) {
        (0, ..) => {}
        (1, Width::Single, &[b]) if (0x20..=0x7e).contains(&b) => out.push(b),
        _ => {
            out.push(REPEAT);
            varint(out, count);
        }
    }
}

/// Decodes packed rows into `out`, replacing what it held but keeping the
/// storage of its rows. Rows may not have more than [`MAX_COLS`] cells nor
/// all of them more than [`MAX_CELLS`].
pub fn unpack_rows(bytes: &[u8], out: &mut Vec<(u16, Row)>) -> Result<(), PackError> {
    let mut spare: Vec<Row> = out.drain(..).map(|(_, r)| r).collect();
    let mut r = Reader { bytes, at: 0 };
    let mut total = 0usize;
    while !r.done() {
        // Empty rows cost no cells, so rows are bounded too.
        if out.len() == usize::from(MAX_ROWS) {
            return Err(PackError);
        }
        let index = u16::try_from(r.varint()?).map_err(|_| PackError)?;
        let wrapped = match r.byte()? {
            0 => false,
            1 => true,
            _ => return Err(PackError),
        };
        let n = r.varint()?;
        if n > u64::from(MAX_COLS) {
            return Err(PackError);
        }
        let n = n as usize;
        total += n;
        if total > MAX_CELLS {
            return Err(PackError);
        }
        let mut row = spare.pop().unwrap_or(Row {
            wrapped: false,
            cells: Vec::new(),
        });
        row.wrapped = wrapped;
        row.cells.clear();
        row.cells.reserve(n);
        let mut style = Style::DEFAULT;
        while row.cells.len() < n {
            let mut tag = r.byte()?;
            if tag == STYLE {
                style = unpack_style(&mut r)?;
                tag = r.byte()?;
                // A repeat copies the cell before it, style and all.
                if tag == REPEAT {
                    return Err(PackError);
                }
            }
            let (width, text) = match tag {
                0x20..=0x7e => {
                    let mut text = CompactString::const_new("");
                    text.push(char::from(tag));
                    (Width::Single, text)
                }
                SINGLE | WIDE | SPACER => {
                    let len = r.varint()?;
                    if len > MAX_TEXT as u64 {
                        return Err(PackError);
                    }
                    let text = std::str::from_utf8(r.take(len as usize)?).map_err(|_| PackError)?;
                    let width = match tag {
                        SINGLE => Width::Single,
                        WIDE => Width::Wide,
                        _ => Width::Spacer,
                    };
                    (width, CompactString::new(text))
                }
                REPEAT => {
                    let count = r.varint()?;
                    let prev = row.cells.last().ok_or(PackError)?.clone();
                    if count == 0 || count > (n - row.cells.len()) as u64 {
                        return Err(PackError);
                    }
                    let count = count as usize;
                    row.cells.extend(std::iter::repeat_n(prev, count));
                    continue;
                }
                _ => return Err(PackError),
            };
            row.cells.push(Cell {
                text,
                width,
                fg: style.fg,
                bg: style.bg,
                underline: style.underline,
                flags: style.flags,
                link: style.link,
            });
        }
        out.push((index, row));
    }
    Ok(())
}

/// The packed form of `cell`'s style, for tests of the format.
#[cfg(test)]
fn style_bytes(cell: &Cell) -> Vec<u8> {
    let mut out = Vec::new();
    pack_style(&mut out, &Style::of(cell));
    out
}

fn pack_style(out: &mut Vec<u8>, style: &Style) {
    varint(out, u64::from(style.flags));
    pack_color(out, style.fg);
    pack_color(out, style.bg);
    match style.underline {
        None => out.push(0),
        Some(c) => {
            out.push(1);
            pack_color(out, c);
        }
    }
    varint(out, style.link.map_or(0, |id| u64::from(id) + 1));
}

fn unpack_style(r: &mut Reader) -> Result<Style, PackError> {
    let flags = u16::try_from(r.varint()?).map_err(|_| PackError)?;
    let fg = unpack_color(r)?;
    let bg = unpack_color(r)?;
    let underline = match r.byte()? {
        0 => None,
        1 => Some(unpack_color(r)?),
        _ => return Err(PackError),
    };
    let link = match r.varint()? {
        0 => None,
        id => Some(u32::try_from(id - 1).map_err(|_| PackError)?),
    };
    Ok(Style {
        fg,
        bg,
        underline,
        flags,
        link,
    })
}

fn pack_color(out: &mut Vec<u8>, color: Color) {
    match color {
        Color::Named(n) => out.extend([0, named_index(n)]),
        Color::Indexed(i) => out.extend([1, i]),
        Color::Rgb(Rgb { r, g, b }) => out.extend([2, r, g, b]),
    }
}

fn unpack_color(r: &mut Reader) -> Result<Color, PackError> {
    Ok(match r.byte()? {
        0 => Color::Named(named(r.byte()?).ok_or(PackError)?),
        1 => Color::Indexed(r.byte()?),
        2 => {
            let [red, green, blue] = r.take(3)? else {
                unreachable!("took three bytes")
            };
            Color::Rgb(Rgb {
                r: *red,
                g: *green,
                b: *blue,
            })
        }
        _ => return Err(PackError),
    })
}

/// A named color's index in the packed format, fixed forever.
fn named_index(color: NamedColor) -> u8 {
    match color {
        NamedColor::Foreground => 0,
        NamedColor::Background => 1,
        NamedColor::Cursor => 2,
        NamedColor::BrightForeground => 3,
        NamedColor::DimForeground => 4,
        NamedColor::DimBlack => 5,
        NamedColor::DimRed => 6,
        NamedColor::DimGreen => 7,
        NamedColor::DimYellow => 8,
        NamedColor::DimBlue => 9,
        NamedColor::DimMagenta => 10,
        NamedColor::DimCyan => 11,
        NamedColor::DimWhite => 12,
    }
}

fn named(index: u8) -> Option<NamedColor> {
    Some(match index {
        0 => NamedColor::Foreground,
        1 => NamedColor::Background,
        2 => NamedColor::Cursor,
        3 => NamedColor::BrightForeground,
        4 => NamedColor::DimForeground,
        5 => NamedColor::DimBlack,
        6 => NamedColor::DimRed,
        7 => NamedColor::DimGreen,
        8 => NamedColor::DimYellow,
        9 => NamedColor::DimBlue,
        10 => NamedColor::DimMagenta,
        11 => NamedColor::DimCyan,
        12 => NamedColor::DimWhite,
        _ => return None,
    })
}

fn varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn done(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn byte(&mut self) -> Result<u8, PackError> {
        let b = *self.bytes.get(self.at).ok_or(PackError)?;
        self.at += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], PackError> {
        let end = self.at.checked_add(n).ok_or(PackError)?;
        let bytes = self.bytes.get(self.at..end).ok_or(PackError)?;
        self.at = end;
        Ok(bytes)
    }

    fn varint(&mut self) -> Result<u64, PackError> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            // The tenth byte has room for one bit.
            if shift == 63 && b > 1 {
                return Err(PackError);
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                // Only the shortest form, so each value has one encoding.
                if b == 0 && shift > 0 {
                    return Err(PackError);
                }
                return Ok(v);
            }
        }
        Err(PackError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(text: &str, width: Width) -> Cell {
        Cell {
            text: text.into(),
            width,
            fg: Color::fg(),
            bg: Color::bg(),
            underline: None,
            flags: 0,
            link: None,
        }
    }

    fn roundtrip(rows: &[(u16, Row)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        pack_rows(rows.iter().map(|(i, r)| (*i, r)), &mut bytes);
        let mut back = vec![(
            9,
            Row {
                wrapped: true,
                cells: vec![cell("x", Width::Single)],
            },
        )];
        unpack_rows(&bytes, &mut back).unwrap();
        assert_eq!(back, rows);
        bytes
    }

    #[test]
    fn rows_come_back_as_they_were() {
        let named = [
            NamedColor::Foreground,
            NamedColor::Background,
            NamedColor::Cursor,
            NamedColor::BrightForeground,
            NamedColor::DimForeground,
            NamedColor::DimBlack,
            NamedColor::DimRed,
            NamedColor::DimGreen,
            NamedColor::DimYellow,
            NamedColor::DimBlue,
            NamedColor::DimMagenta,
            NamedColor::DimCyan,
            NamedColor::DimWhite,
        ];
        let mut cells = vec![
            cell("a", Width::Single),
            cell("a", Width::Single),
            cell("a", Width::Single),
            cell("漢", Width::Wide),
            cell("", Width::Spacer),
            cell("é", Width::Single),
            cell("\u{7f}", Width::Single),
            cell("", Width::Single),
            cell("e\u{301}\u{302}", Width::Single),
        ];
        for (i, n) in named.into_iter().enumerate() {
            let mut c = cell("n", Width::Single);
            c.fg = Color::Named(n);
            c.bg = Color::Indexed(i as u8);
            c.underline = (i % 2 == 0).then_some(Color::Rgb(Rgb {
                r: 1,
                g: 2,
                b: i as u8,
            }));
            c.flags = 1 << (i % 11);
            c.link = (i % 3 == 0).then_some(u32::MAX - i as u32);
            cells.push(c.clone());
            cells.push(c);
        }
        cells.push(cell(" ", Width::Single));
        let rows = vec![
            (
                3,
                Row {
                    wrapped: true,
                    cells: cells.clone(),
                },
            ),
            (
                0,
                Row {
                    wrapped: false,
                    cells: Vec::new(),
                },
            ),
            (
                999,
                Row {
                    wrapped: false,
                    cells: vec![cell(" ", Width::Single); 120],
                },
            ),
        ];
        let bytes = roundtrip(&rows);
        // A blank row is its index, wrap, count, a blank and a repeat.
        assert!(bytes.ends_with(&[0xe7, 0x07, 0, 120, b' ', REPEAT, 119]));
        roundtrip(&[]);
    }

    #[test]
    fn plain_text_takes_a_byte_a_cell() {
        let row = Row {
            wrapped: false,
            cells: "hello world"
                .chars()
                .map(|c| cell(&c.to_string(), Width::Single))
                .collect(),
        };
        let bytes = roundtrip(&[(1, row)]);
        assert_eq!(bytes, b"\x01\x00\x0bhello world");
    }

    #[test]
    fn styles_are_written_where_they_change() {
        let mut bold = cell("b", Width::Single);
        bold.flags = Cell::FLAG_BOLD;
        let row = Row {
            wrapped: false,
            cells: vec![bold.clone(), bold, cell("c", Width::Single)],
        };
        let bytes = roundtrip(&[(0, row)]);
        let default = style_bytes(&cell("c", Width::Single));
        assert_eq!(default, [0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(
            bytes,
            [
                &[0, 0, 3, STYLE, 1, 0, 0, 0, 1, 0, 0, b'b', b'b', STYLE][..],
                &default,
                b"c"
            ]
            .concat()
        );
    }

    #[test]
    fn malformed_bytes_are_refused() {
        let bad: &[&[u8]] = &[
            // Truncated row header and cells.
            &[0],
            &[0, 0],
            &[0, 0, 2, b'a'],
            // Wrap flag other than 0 or 1.
            &[0, 2, 0],
            // Unknown tag, repeat first or past the row, empty repeat.
            &[0, 0, 1, 0x05],
            &[0, 0, 1, REPEAT, 1],
            &[0, 0, 2, b'a', REPEAT, 2],
            &[0, 0, 2, b'a', REPEAT, 0],
            // Text that isn't UTF-8 or runs past the end.
            &[0, 0, 1, SINGLE, 1, 0xff],
            &[0, 0, 1, SINGLE, 5, b'a'],
            // Unknown color kind and named color.
            &[0, 0, 1, STYLE, 0, 3, 0],
            &[0, 0, 1, STYLE, 0, 0, 13],
            // Wider than any terminal; an index past u16; a long varint.
            &[0, 0, 0xe9, 0x07],
            &[0x80, 0x80, 0x04, 0, 0],
            &[0x80, 0x00, 0, 0],
            // A tenth varint byte past u64, which would wrap to index 0.
            &[
                0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02, 0, 0,
            ],
        ];
        for bytes in bad {
            assert_eq!(
                unpack_rows(bytes, &mut Vec::new()),
                Err(PackError),
                "{bytes:?}"
            );
        }
        // A style can't precede a repeat, which copies the cell before it.
        let mut styled = cell("a", Width::Single);
        styled.fg = Color::Named(NamedColor::DimRed);
        let mut bytes = vec![0, 0, 2, b'a', STYLE];
        bytes.extend(style_bytes(&styled));
        bytes.extend([REPEAT, 1]);
        assert_eq!(unpack_rows(&bytes, &mut Vec::new()), Err(PackError));
    }

    #[test]
    fn frames_hold_at_most_max_rows_rows() {
        let empty = Row {
            wrapped: false,
            cells: Vec::new(),
        };
        let mut bytes = Vec::new();
        pack_rows((0..MAX_ROWS).map(|i| (i, &empty)), &mut bytes);
        assert!(unpack_rows(&bytes, &mut Vec::new()).is_ok());
        pack_rows([(0, &empty)], &mut bytes);
        assert_eq!(unpack_rows(&bytes, &mut Vec::new()), Err(PackError));
    }

    #[test]
    fn rows_may_hold_at_most_a_frame_of_cells() {
        let row = Row {
            wrapped: false,
            cells: vec![cell("a", Width::Single); usize::from(MAX_COLS)],
        };
        let n = MAX_CELLS / usize::from(MAX_COLS);
        let mut bytes = Vec::new();
        pack_rows((0..=n as u16).map(|i| (i, &row)), &mut bytes);
        assert_eq!(unpack_rows(&bytes, &mut Vec::new()), Err(PackError));
        bytes.clear();
        pack_rows((0..n as u16).map(|i| (i, &row)), &mut bytes);
        assert!(unpack_rows(&bytes, &mut Vec::new()).is_ok());
    }
}
