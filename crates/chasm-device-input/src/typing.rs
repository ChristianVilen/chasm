//! Typing exact text: how it reaches a field, and whether it arrived.
//!
//! Text normally goes as one unicode keyboard event, which carries any
//! characters and which autocorrect leaves alone. Secure fields ignore those
//! events, so they take key presses, or their value set directly when the keys
//! for the text aren't known.

use std::fmt;

use unicode_segmentation::UnicodeSegmentation;

use crate::keys::Key;
use crate::tree::Node;

/// Which characters the keys of the device's hardware keyboard are known to
/// give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyLayout {
    /// Every ASCII character is where a US keyboard has it.
    Us,
    /// The unaccented letters and the digits are.
    LettersAndDigits,
    /// None are known to be.
    Unknown,
}

impl KeyLayout {
    /// From the names of the layouts the user has. Any of them may be the one
    /// in use, so only what they agree on is known.
    pub fn from_names(layouts: &[impl AsRef<str>]) -> Self {
        const US: [&str; 2] = ["US", "ABC"];
        const SAME_LETTERS_AND_DIGITS: [&str; 12] = [
            "Australian",
            "British",
            "Canadian",
            "Danish",
            "Dutch",
            "Finnish",
            "Irish",
            "Norwegian",
            "Portuguese",
            "Spanish",
            "Swedish",
            "Swedish - Pro",
        ];
        let is_us = |l: &str| US.contains(&l);
        let mut names = layouts.iter().map(AsRef::as_ref);
        if layouts.is_empty() {
            KeyLayout::Unknown
        } else if names.clone().all(is_us) {
            KeyLayout::Us
        } else if names.all(|l| is_us(l) || SAME_LETTERS_AND_DIGITS.contains(&l)) {
            KeyLayout::LettersAndDigits
        } else {
            KeyLayout::Unknown
        }
    }

    /// The key that gives `c`, and whether with Shift, if that is known.
    fn key_for(self, c: char) -> Option<(Key, bool)> {
        let known = match self {
            KeyLayout::Us => true,
            KeyLayout::LettersAndDigits => c.is_ascii_alphanumeric(),
            KeyLayout::Unknown => false,
        };
        known.then(|| Key::for_us_layout(c)).flatten()
    }
}

/// How text is sent to a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeRoute {
    /// As one unicode keyboard event.
    Unicode,
    /// As key presses, each with or without Shift.
    Keys(Vec<(Key, bool)>),
    /// By setting the field's value, which replaces what it holds.
    SetValue,
}

/// Why text can't be typed exactly into a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeRefusal {
    /// No text field has the keyboard.
    NoFocusedField,
    /// The element isn't one that takes text.
    NotATextField,
    /// A one-line field can't hold a line break. Pressing Return is a
    /// separate action.
    LineBreakInOneLineField,
    /// These characters can only be given to a secure field by setting its
    /// value, which would replace what it already holds.
    SecureFieldNotEmpty,
    /// The field kept old text that was to be replaced, so nothing was typed.
    OldTextStays,
}

impl fmt::Display for TypeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TypeRefusal::NoFocusedField => "no text field has the keyboard",
            TypeRefusal::NotATextField => "the element does not take text",
            TypeRefusal::LineBreakInOneLineField => {
                "the field holds one line; type without the line break and press Return"
            }
            TypeRefusal::SecureFieldNotEmpty => {
                "the secure field already holds text, which this text can only replace"
            }
            TypeRefusal::OldTextStays => "the field could not be emptied, so nothing was typed",
        })
    }
}

impl std::error::Error for TypeRefusal {}

/// Chooses how to type `text` into `field`. `replacing` says that what the
/// field holds is meant to go.
pub fn route(
    field: &Node,
    text: &str,
    layout: KeyLayout,
    replacing: bool,
) -> Result<TypeRoute, TypeRefusal> {
    if !field.kind.is_text_input() {
        return Err(TypeRefusal::NotATextField);
    }
    if field.kind.is_one_line() && text.contains(['\n', '\r']) {
        return Err(TypeRefusal::LineBreakInOneLineField);
    }
    if !field.secure {
        return Ok(TypeRoute::Unicode);
    }
    match text.chars().map(|c| layout.key_for(c)).collect() {
        Some(keys) => Ok(TypeRoute::Keys(keys)),
        _ if replacing || field.secret_len == Some(0) => Ok(TypeRoute::SetValue),
        _ => Err(TypeRefusal::SecureFieldNotEmpty),
    }
}

/// What reading the field back after typing says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confirmation {
    /// The field holds the text where it was typed.
    Exact,
    /// A secure field grew by the text's length. Its text can't be read.
    LengthOnly,
    /// The field holds something else: the app formatted, limited or refused
    /// the text.
    Differs,
    /// The field is gone, or reads the same whether or not the text arrived.
    Unknown,
}

/// Compares `field` before typing `text` with the same field `after`.
pub fn confirm(field: &Node, after: Option<&Node>, text: &str, replacing: bool) -> Confirmation {
    let Some(after) = after else {
        return Confirmation::Unknown;
    };
    if field.secure {
        let before = if replacing {
            0
        } else {
            field.secret_len.unwrap_or(0)
        };
        // One bullet stands for one character as a person counts them, and in
        // a web page for one unit of UTF-16.
        let typed = match field.is_web_content() {
            true => text.encode_utf16().count(),
            false => text.graphemes(true).count(),
        };
        return if after.secret_len == Some(before + typed) {
            Confirmation::LengthOnly
        } else {
            Confirmation::Differs
        };
    }
    let before = if replacing {
        ""
    } else {
        field.value.as_deref().unwrap_or_default()
    };
    let value = after.value.as_deref().unwrap_or_default();
    if was_inserted(before, value, text) {
        Confirmation::Exact
    } else if value.is_empty() && after.placeholder.as_deref() == Some(text) {
        Confirmation::Unknown
    } else {
        Confirmation::Differs
    }
}

/// Whether a field is as it was just before text was typed: nothing of the
/// text has come yet, or the app takes none of it.
pub fn is_untouched(field: &Node, now: &Node, replacing: bool) -> bool {
    if field.secure {
        let before = field.secret_len.filter(|_| !replacing).unwrap_or(0);
        return now.secret_len.unwrap_or(0) == before;
    }
    let before = field.value.as_deref().filter(|_| !replacing);
    now.value.as_deref().unwrap_or_default() == before.unwrap_or_default()
}

/// Whether `after` is `before` with `text` put in somewhere, possibly over a
/// selection.
fn was_inserted(before: &str, after: &str, text: &str) -> bool {
    after.match_indices(text).any(|(at, _)| {
        let (head, tail) = (&after[..at], &after[at + text.len()..]);
        head.len() + tail.len() <= before.len()
            && before.starts_with(head)
            && before.ends_with(tail)
    }) || text.is_empty() && before == after
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::node;
    use crate::tree::Kind;

    fn field(kind: Kind, value: &str) -> Node {
        let mut n = node(1, kind, "Field");
        n.value = Some(value.into());
        n
    }

    fn secure(len: usize) -> Node {
        let mut n = node(1, Kind::TextField, "Password");
        n.secure = true;
        n.secret_len = Some(len);
        n
    }

    #[test]
    fn only_what_every_layout_agrees_on_is_known() {
        let known = |names: &[&str]| KeyLayout::from_names(names);
        assert_eq!(known(&["US", "ABC"]), KeyLayout::Us);
        assert_eq!(known(&["US", "Finnish"]), KeyLayout::LettersAndDigits);
        assert_eq!(known(&["US", "German"]), KeyLayout::Unknown);
        assert_eq!(known(&["French"]), KeyLayout::Unknown);
        assert_eq!(known(&[]), KeyLayout::Unknown);
    }

    #[test]
    fn secure_fields_take_keys_and_others_unicode_events() {
        let us = KeyLayout::Us;
        assert_eq!(
            route(&field(Kind::TextField, ""), "aä", us, false),
            Ok(TypeRoute::Unicode)
        );
        assert_eq!(
            route(&secure(3), "aB", us, false),
            Ok(TypeRoute::Keys(vec![(Key(4), false), (Key(5), true)]))
        );
        assert_eq!(route(&secure(0), "ä", us, false), Ok(TypeRoute::SetValue));
        assert_eq!(
            route(&secure(0), "a", KeyLayout::Unknown, false),
            Ok(TypeRoute::SetValue)
        );
        assert_eq!(
            route(&secure(3), "ä", us, false),
            Err(TypeRefusal::SecureFieldNotEmpty)
        );
        assert_eq!(route(&secure(3), "ä", us, true), Ok(TypeRoute::SetValue));
        let some = KeyLayout::LettersAndDigits;
        let keys = Ok(TypeRoute::Keys(vec![(Key(4), true), (Key(0x1e), false)]));
        assert_eq!(route(&secure(0), "A1", some, false), keys);
        assert_eq!(
            route(&secure(0), "A1!", some, false),
            Ok(TypeRoute::SetValue)
        );
    }

    #[test]
    fn a_line_break_is_refused_where_it_would_become_a_space() {
        let text = "a\nb";
        assert_eq!(
            route(&field(Kind::TextField, ""), text, KeyLayout::Us, false),
            Err(TypeRefusal::LineBreakInOneLineField)
        );
        assert_eq!(
            route(&field(Kind::TextView, ""), text, KeyLayout::Us, false),
            Ok(TypeRoute::Unicode)
        );
        assert_eq!(
            route(&node(1, Kind::Button, "b"), "a", KeyLayout::Us, false),
            Err(TypeRefusal::NotATextField)
        );
    }

    #[test]
    fn reading_back_tells_exact_text_from_changed_text() {
        let check = |before: &str, after: &str, text: &str| {
            let (b, a) = (
                field(Kind::TextField, before),
                field(Kind::TextField, after),
            );
            confirm(&b, Some(&a), text, false)
        };
        assert_eq!(check("", "hello", "hello"), Confirmation::Exact);
        assert_eq!(check("ad", "abcd", "bc"), Confirmation::Exact);
        assert_eq!(check("a selected d", "abcd", "bc"), Confirmation::Exact);
        assert_eq!(check("aa", "aaa", "a"), Confirmation::Exact);
        assert_eq!(check("", "quick", "quikc"), Confirmation::Differs);
        assert_eq!(check("ab", "ab", "c"), Confirmation::Differs);
        assert_eq!(check("ab", "xbc", "c"), Confirmation::Differs);
        assert_eq!(
            confirm(&field(Kind::TextField, ""), None, "a", false),
            Confirmation::Unknown
        );
    }

    #[test]
    fn replacing_expects_nothing_of_the_old_text() {
        let old = field(Kind::TextField, "old");
        let check = |after: &str| confirm(&old, Some(&field(Kind::TextField, after)), "new", true);
        assert_eq!(check("new"), Confirmation::Exact);
        assert_eq!(check("oldnew"), Confirmation::Differs);
    }

    #[test]
    fn text_equal_to_the_placeholder_cannot_be_confirmed() {
        let mut empty = field(Kind::TextField, "");
        empty.placeholder = Some("Name".into());
        assert_eq!(
            confirm(&empty, Some(&empty), "Name", false),
            Confirmation::Unknown
        );
    }

    #[test]
    fn a_secure_field_is_confirmed_by_length() {
        assert_eq!(
            confirm(&secure(2), Some(&secure(5)), "a👨‍👩‍👧b", false),
            Confirmation::LengthOnly
        );
        let mut in_page = secure(0);
        in_page.class = "WebAccessibilityObjectWrapper".into();
        assert_eq!(
            confirm(&in_page, Some(&secure(5)), "ä👍🏽", false),
            Confirmation::LengthOnly
        );
        assert_eq!(
            confirm(&secure(2), Some(&secure(2)), "abc", false),
            Confirmation::Differs
        );
    }
}
