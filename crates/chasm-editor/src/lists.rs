//! Markdown lists that go on by themselves: what a new line in a list item
//! puts in, independent of the buffer.

use std::ops::Range;

/// Indentation this wide makes a line code unless it is inside an item.
const CODE_INDENT: usize = 4;
/// Markdown takes at most nine digits.
const MAX_NUMBER: u32 = 999_999_999;
/// A larger number starts a sentence, such as "1984. A year", unless the
/// item before it counts up to it.
const MAX_FIRST_NUMBER: u32 = 999;

/// Edits for a list, each to the text as the ones before it left it. The
/// last is the one at the caret.
#[derive(Debug)]
pub(crate) struct ListEdit {
    pub changes: Vec<(Range<usize>, String)>,
    pub caret: usize,
    /// The marker it put in, with its indentation, up to the caret.
    pub marker: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark<'a> {
    Bullet(char),
    Number {
        digits: &'a str,
        value: u32,
        delimiter: char,
    },
}

/// The list item a line starts.
#[derive(Clone, Copy, Debug)]
struct Item<'a> {
    indent: &'a str,
    mark: Mark<'a>,
    /// The space after the mark.
    pad: &'a str,
    /// The space after the checkbox, if it has one.
    checkbox: Option<&'a str>,
    /// Where its text starts in the line.
    text: usize,
}

struct Line<'a> {
    start: usize,
    text: &'a str,
    /// Inside a fenced code block, or the fence that ends one.
    code: bool,
    /// Has the fence that starts a code block.
    opens: bool,
}

impl Line<'_> {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }

    fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    fn item(&self) -> Option<Item<'_>> {
        (!self.code).then(|| Item::parse(self.text)).flatten()
    }
}

impl<'a> Item<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let rest = line.trim_start_matches([' ', '\t']);
        let indent = &line[..line.len() - rest.len()];
        let first = rest.chars().next()?;
        let (mark, after) = if matches!(first, '-' | '*' | '+') {
            let same = rest.chars().filter(|c| !c.is_whitespace());
            if first != '+' && same.clone().count() > 2 && same.clone().all(|c| c == first) {
                // A thematic break, such as `* * *`.
                return None;
            }
            (Mark::Bullet(first), &rest[1..])
        } else {
            let digits = &rest[..rest.bytes().take_while(u8::is_ascii_digit).count()];
            if digits.len() > 9 {
                return None;
            }
            let value = digits.parse().ok()?;
            let after = &rest[digits.len()..];
            let delimiter = after.chars().next().filter(|c| matches!(c, '.' | ')'))?;
            let mark = Mark::Number {
                digits,
                value,
                delimiter,
            };
            (mark, &after[1..])
        };
        let pad = leading_space(after);
        if pad.is_empty() {
            return None;
        }
        let content = &after[pad.len()..];
        let checkbox = ["[ ]", "[x]", "[X]"]
            .iter()
            .find_map(|b| content.strip_prefix(b))
            .filter(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
            .map(leading_space);
        let content = checkbox.map_or(content, |space| &content[3 + space.len()..]);
        Some(Self {
            indent,
            mark,
            pad,
            checkbox,
            text: line.len() - content.len(),
        })
    }

    fn width(&self) -> usize {
        width(self.indent)
    }

    /// The marker of the item after it, its checkbox unchecked.
    fn next(&self) -> Option<String> {
        let mark = match self.mark {
            Mark::Bullet(c) => c.to_string(),
            Mark::Number {
                digits,
                value,
                delimiter,
            } => {
                let next = Some(value + 1).filter(|n| *n <= MAX_NUMBER)?;
                format!("{}{delimiter}", number_like(digits, next))
            }
        };
        let checkbox = match self.checkbox {
            Some("") => "[ ] ".to_owned(),
            Some(space) => format!("[ ]{space}"),
            None => String::new(),
        };
        Some(format!("{}{mark}{}{checkbox}", self.indent, self.pad))
    }
}

/// `value`, with leading zeros if `digits` has them.
fn number_like(digits: &str, value: u32) -> String {
    let zeros = if digits.starts_with('0') {
        digits.len()
    } else {
        0
    };
    format!("{value:0zeros$}")
}

fn leading_space(text: &str) -> &str {
    &text[..text.len() - text.trim_start_matches([' ', '\t']).len()]
}

/// The columns `text` is indented by; a tab goes to the next multiple of 4.
fn width(text: &str) -> usize {
    leading_space(text).chars().fold(0, |column, c| match c {
        '\t' => column + 4 - column % 4,
        _ => column + 1,
    })
}

/// The character and length of the fence `text` starts with.
fn fence(text: &str) -> Option<(char, usize)> {
    let c = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = text.len() - text.trim_start_matches(c).len();
    (len >= 3).then_some((c, len))
}

fn lines(text: &str) -> Vec<Line<'_>> {
    let mut open: Option<(char, usize)> = None;
    let mut start = 0;
    text.split('\n')
        .map(|text| {
            let code = open.is_some();
            let mut opens = false;
            if let Some((c, len)) = open {
                let line = text.trim();
                if fence(line).is_some_and(|(with, n)| with == c && n >= len && n == line.len()) {
                    open = None;
                }
            } else {
                // A fence can follow the marker of an item.
                let mut body = text.trim_start();
                while let Some(item) = Item::parse(body) {
                    body = body[item.text..].trim_start();
                }
                open = fence(body).filter(|(c, n)| *c == '~' || !body[*n..].contains('`'));
                opens = open.is_some();
            }
            let line = Line {
                start,
                text,
                code,
                opens,
            };
            start += text.len() + 1;
            line
        })
        .collect()
}

fn line_at(lines: &[Line], offset: usize) -> usize {
    lines.partition_point(|line| line.start <= offset) - 1
}

/// The item that the one on line `ix`, `width` columns in, is nested in.
fn parent<'a>(lines: &'a [Line], ix: usize, width: usize) -> Option<Item<'a>> {
    if width == 0 {
        return None;
    }
    for line in lines[..ix].iter().rev() {
        match line.item() {
            Some(item) if item.width() < width => return Some(item),
            Some(_) => {}
            None if line.code || line.opens || line.is_blank() => {}
            // Text at the margin ends the list above it.
            None if self::width(line.text) == 0 => return None,
            None => {}
        }
    }
    None
}

/// Whether the numbered item before the one on line `ix` counts up to it.
fn follows_on(lines: &[Line], ix: usize, item: &Item) -> bool {
    let Mark::Number {
        value, delimiter, ..
    } = item.mark
    else {
        return false;
    };
    lines[..ix]
        .iter()
        .rev()
        .filter(|line| !line.code && !line.is_blank())
        .find(|line| width(line.text) <= item.width())
        .and_then(Line::item)
        .is_some_and(|before| {
            before.width() == item.width()
                && matches!(before.mark, Mark::Number { value: v, delimiter: d, .. }
                    if d == delimiter && v + 1 == value)
        })
}

/// The item on line `ix`, unless the line only looks like one.
fn item_at<'a>(lines: &'a [Line], ix: usize) -> Option<Item<'a>> {
    let line = &lines[ix];
    let item = line.item().filter(|_| !line.opens)?;
    if item.width() >= CODE_INDENT && parent(lines, ix, item.width()).is_none() {
        return None;
    }
    if let Mark::Number { value, .. } = item.mark
        && value > MAX_FIRST_NUMBER
        && !follows_on(lines, ix, &item)
    {
        return None;
    }
    Some(item)
}

/// Counts the items after line `ix` on from `next`, in the list that `item`
/// is in: the changes, last first. Past a blank line only items that
/// counted on before are in the same list.
fn renumber(lines: &[Line], ix: usize, item: &Item, mut next: u32) -> Vec<(Range<usize>, String)> {
    let Mark::Number {
        value: mut before,
        delimiter,
        ..
    } = item.mark
    else {
        return Vec::new();
    };
    let mut changes = Vec::new();
    let mut gap = false;
    for line in &lines[ix + 1..] {
        let found = line.item();
        if line.code || line.is_blank() || (line.opens && found.is_none()) {
            gap = true;
            continue;
        }
        let width = width(line.text);
        if width > item.width() {
            continue;
        }
        let Some(Item {
            indent,
            mark:
                Mark::Number {
                    digits,
                    value,
                    delimiter: d,
                },
            ..
        }) = found
        else {
            break;
        };
        if width < item.width()
            || d != delimiter
            || (gap && value != before + 1)
            || next > MAX_NUMBER
        {
            break;
        }
        let new = number_like(digits, next);
        if new != digits {
            let start = line.start + indent.len();
            changes.push((start..start + digits.len(), new));
        }
        before = value;
        next += 1;
        gap = false;
    }
    changes.reverse();
    changes
}

/// What a new line at `caret` does in a list item: starts the next item, or
/// ends the list from an empty one, one level at a time. `None` where it is
/// just a line break.
pub(crate) fn new_line(text: &str, caret: usize) -> Option<ListEdit> {
    let lines = lines(text);
    let ix = line_at(&lines, caret);
    let line = &lines[ix];
    let item = item_at(&lines, ix)?;
    if caret < line.start + item.text {
        return None;
    }
    if line.text[item.text..].trim().is_empty() {
        let parent = parent(&lines, ix, item.width());
        let marker = match &parent {
            Some(parent) => parent.next()?,
            None => String::new(),
        };
        let list = parent.as_ref().unwrap_or(&item);
        let mut changes = match list.mark {
            Mark::Number { value, .. } => renumber(
                &lines,
                ix,
                list,
                value + if parent.is_some() { 2 } else { 0 },
            ),
            Mark::Bullet(_) => Vec::new(),
        };
        let caret = line.start + marker.len();
        changes.push((line.start..line.end(), marker));
        return Some(ListEdit {
            changes,
            caret,
            marker: parent.is_some().then_some(line.start..caret),
        });
    }
    let marker = item.next()?;
    let mut changes = match item.mark {
        Mark::Number { value, .. } => renumber(&lines, ix, &item, value + 2),
        Mark::Bullet(_) => Vec::new(),
    };
    let start = caret + 1;
    let end = start + marker.len();
    let space = leading_space(&text[caret..line.end()]).len();
    changes.push((caret..caret + space, format!("\n{marker}")));
    Some(ListEdit {
        changes,
        caret: end,
        marker: Some(start..end),
    })
}

/// Takes out `marker`, which [`new_line`] put in.
pub(crate) fn remove_marker(text: &str, marker: Range<usize>) -> ListEdit {
    let lines = lines(text);
    let ix = line_at(&lines, marker.start);
    let mut changes = match lines[ix].item() {
        Some(
            item @ Item {
                mark: Mark::Number { value, .. },
                ..
            },
        ) => renumber(&lines, ix, &item, value),
        _ => Vec::new(),
    };
    let caret = marker.start;
    changes.push((marker, String::new()));
    ListEdit {
        changes,
        caret,
        marker: None,
    }
}

#[cfg(test)]
mod tests {
    use crate::buffer::Buffer;

    /// A buffer of `text`, where `|` is the caret, or two the selection.
    fn buffer(text: &str) -> Buffer {
        let mut b = Buffer::new(&text.replace('|', ""));
        let start = text.find('|').expect("a caret");
        let end = text.rfind('|').unwrap();
        b.select_range(start..end.saturating_sub(1).max(start), false);
        b
    }

    fn shown(b: &Buffer) -> String {
        assert!(b.selection().is_empty());
        let mut text = b.text().to_owned();
        text.insert(b.selection().head, '|');
        text
    }

    #[test]
    fn a_new_line_goes_on_with_the_list_or_ends_it_as_one_undo_step() {
        for (before, after) in [
            // The next item.
            ("- a|", "- a\n- |"),
            ("  * a|", "  * a\n  * |"),
            ("+ a|\n+ b", "+ a\n+ |\n+ b"),
            ("- [x] a|", "- [x] a\n- [ ] |"),
            ("1. [X] a|", "1. [X] a\n2. [ ] |"),
            ("- [x](url)|", "- [x](url)\n- |"),
            ("9) a|", "9) a\n10) |"),
            ("09. a|", "09. a\n10. |"),
            ("- a\n    - b|", "- a\n    - b\n    - |"),
            // Split, at the start of the text, and over a selection.
            ("- one| two", "- one\n- |two"),
            ("- |a", "- \n- |a"),
            ("1. a|b\n2. c|d\n3. e", "1. a\n2. |d\n3. e"),
            // The items after it count on, over what is nested in them.
            (
                "1. a|\n2. b\n   - x\n   1. y\n3. c\n\n4. d\n\n1. other",
                "1. a\n2. |\n3. b\n   - x\n   1. y\n4. c\n\n5. d\n\n1. other",
            ),
            ("1. a|\n2. b\ntext\n3. c", "1. a\n2. |\n3. b\ntext\n3. c"),
            (
                "1. a|\n```\n2. x\n```\n2. b",
                "1. a\n2. |\n```\n2. x\n```\n3. b",
            ),
            // An empty item goes out a level, then ends the list.
            ("- a\n- |", "- a\n|"),
            ("- [ ] |", "|"),
            ("1. a\n2. |\n3. b", "1. a\n|\n2. b"),
            ("1. a\n    - x\n    - |\n2. b", "1. a\n    - x\n2. |\n3. b"),
            ("- [x] a\n\n    1. |", "- [x] a\n\n- [ ] |"),
            // Just a line break.
            ("|- a", "\n|- a"),
            ("-| a", "-\n| a"),
            ("- |[ ] a", "- \n|[ ] a"),
            ("a - b|", "a - b\n|"),
            ("-v|", "-v\n|"),
            ("-5 degrees|", "-5 degrees\n|"),
            ("* * *|", "* * *\n|"),
            ("1984. A year|", "1984. A year\n|"),
            ("999. a\n1000. b|", "999. a\n1000. b\n1001. |"),
            ("999999999. a|", "999999999. a\n|"),
            // Code.
            ("```\n- a|", "```\n- a\n|"),
            ("- ```sh|", "- ```sh\n|"),
            ("~~~\n```\n- a|\n~~~", "~~~\n```\n- a\n|\n~~~"),
            ("```\nx\n```\n- a|", "```\nx\n```\n- a\n- |"),
            ("text\n\n    - a|", "text\n\n    - a\n|"),
        ] {
            let mut b = buffer(before);
            let (text, selection) = (b.text().to_owned(), b.selection());
            b.new_line_in_lists();
            assert_eq!(shown(&b), after, "{before:?}");
            b.undo();
            assert_eq!((b.text(), b.selection()), (&*text, selection));
            assert!(!b.can_undo(), "{before:?}");
            b.redo();
            assert_eq!(shown(&b), after, "{before:?}");
        }
    }

    #[test]
    fn only_an_empty_item_that_came_by_itself_and_last_is_not_sent() {
        for (before, sent) in [
            ("- a|", "- a"),
            ("1. [x] a|\n", "1. [x] a"),
            ("- a\n    - |", "- a"),
            ("- a @file|", "- a @file"),
            ("```\nx\n```\n- a|", "```\nx\n```\n- a"),
            // Something is after it, or it is a plain line break.
            ("- a|\n- b", "- a\n- \n- b"),
            ("- one| two", "- one\n- two"),
            ("```\n- a|", "```\n- a\n"),
        ] {
            let mut b = buffer(before);
            b.new_line_in_lists();
            // Moving the caret changes nothing.
            b.select_range(0..0, false);
            assert_eq!(b.text_to_send(), sent, "{before:?}");
        }
        // Typed ones are sent, also over one that came by itself.
        assert_eq!(buffer("- |").text_to_send(), "- ");
        assert_eq!(buffer("- a\n- |").text_to_send(), "- a\n- ");
        let mut b = buffer("- a|");
        b.new_line_in_lists();
        b.backspace();
        b.insert("- ");
        assert_eq!(b.text_to_send(), "- a\n- ");
    }

    #[test]
    fn backspace_takes_out_only_a_marker_that_came_by_itself() {
        for (before, after) in [
            ("- a|", "- a\n|"),
            ("1. a| b\n2. c", "1. a\n|b\n2. c"),
            ("- a\n    - [ ] b|", "- a\n    - [ ] b\n|"),
        ] {
            let mut b = buffer(before);
            b.new_line_in_lists();
            let continued = shown(&b);
            b.backspace();
            assert_eq!(shown(&b), after);
            b.undo();
            assert_eq!(shown(&b), continued);
        }
        // A typed marker goes a character at a time, and so does one with
        // text typed after it.
        let mut b = buffer("- a\n- |");
        b.backspace();
        assert_eq!(shown(&b), "- a\n-|");
        let mut b = buffer("- a|");
        b.new_line_in_lists();
        b.insert("x");
        b.backspace();
        assert_eq!(shown(&b), "- a\n- |");
        b.backspace();
        assert_eq!(shown(&b), "- a\n-|");
    }
}
