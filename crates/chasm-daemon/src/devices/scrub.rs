//! Hiding what was typed as a secret in all that is told of a device.

use std::borrow::Cow;
use std::ops::Range;

use chasm_device_protocol::UiTree;

use super::screen;

/// What is shown where a secret was.
const MARK: &str = "[secret]";

/// Hides secrets in texts that are written or told.
pub(super) struct Scrub {
    secrets: Vec<String>,
}

/// Up to this length a secret is found where it overlaps itself.
const MAX_OVERLAPPING: usize = 256;

impl Scrub {
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        // Each also as it is on one line.
        let forms = secrets.into_iter().flat_map(|s| {
            let plain = screen::plain(&s, usize::MAX);
            let other = (plain != s).then_some(plain);
            std::iter::once(s).chain(other)
        });
        Self {
            secrets: forms.filter(|s| !s.is_empty()).collect(),
        }
    }

    /// `text` on one line and cut to `max` characters ([`screen::plain`])
    /// without any secret. To be used wherever a text is cut: of a secret
    /// that was cut the rest isn't found.
    pub fn plain(&self, text: &str, max: usize) -> String {
        screen::plain(&self.text(&screen::plain(text, usize::MAX)), max)
    }

    /// `tree` without any secret in what its elements say. Not for finding
    /// or acting on them: they are known by their labels.
    pub fn tree<'t>(&self, tree: &'t UiTree) -> Cow<'t, UiTree> {
        if self.secrets.is_empty() {
            return Cow::Borrowed(tree);
        }
        let mut tree = tree.clone();
        for n in &mut tree.nodes {
            let said = [&mut n.element.label, &mut n.value, &mut n.placeholder];
            for text in said.into_iter().flatten() {
                *text = self.text(text);
            }
        }
        Cow::Owned(tree)
    }

    /// `text` with the mark for what any secret covers. Those that overlap
    /// or touch are replaced as one, so that none leaves a part of another.
    /// A mark beside one stays as it is.
    pub fn text(&self, text: &str) -> String {
        let mut found = self.places(text);
        if found.is_empty() {
            return text.to_owned();
        }
        found.extend((text.match_indices(MARK)).map(|(at, m)| at..at + m.len()));
        found.sort_unstable_by_key(|r| r.start);
        let mut out = String::with_capacity(text.len());
        let mut end = None;
        for range in found {
            if end.is_none_or(|end| range.start > end) {
                out.push_str(&text[end.unwrap_or(0)..range.start]);
                out.push_str(MARK);
            }
            end = end.max(Some(range.end));
        }
        out.push_str(&text[end.unwrap_or(0)..]);
        out
    }

    fn places(&self, text: &str) -> Vec<Range<usize>> {
        self.secrets.iter().flat_map(|s| places(text, s)).collect()
    }
}

/// Where `secret` is in `text`.
fn places(text: &str, secret: &str) -> Vec<Range<usize>> {
    // A short one is part of too many words to be known by itself.
    if secret.chars().count() < 4 {
        let whole = text.trim() == secret.trim();
        return whole.then_some(0..text.len()).into_iter().collect();
    }
    // The next may begin within this one. In a long one that would take
    // time by the square of its length.
    let step = match secret.chars().next() {
        Some(first) if secret.len() <= MAX_OVERLAPPING => first.len_utf8(),
        _ => secret.len(),
    };
    let mut places = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(secret) {
        let start = from + at;
        places.push(start..start + secret.len());
        from = start + step;
    }
    places
}

impl std::fmt::Debug for Scrub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Scrub({})", self.secrets.len())
    }
}

#[cfg(test)]
mod tests {
    use chasm_device_protocol::{ElementRef, Node};

    use super::*;

    #[test]
    fn a_secret_is_hidden_wherever_it_is_said() {
        let scrub = Scrub::new(["tide-7731".into(), "7".into(), String::new()]);
        assert_eq!(scrub.text("pass tide-7731!"), "pass [secret]!");
        assert_eq!(scrub.text(" 7"), "[secret]");
        assert_eq!(scrub.text("7 boats"), "7 boats");
        let tree = UiTree {
            nodes: vec![Node {
                element: ElementRef {
                    label: Some("You typed tide-7731".into()),
                    ..ElementRef::default()
                },
                ..Node::default()
            }],
            ..UiTree::default()
        };
        let label = &scrub.tree(&tree).nodes[0].element.label;
        assert_eq!(label.as_deref(), Some("You typed [secret]"));
        assert!(!format!("{scrub:?}").contains("7731"));
    }

    #[test]
    fn a_secret_where_a_text_is_cut_leaves_no_beginning() {
        // Two spaces, which a text on one line has as one.
        let scrub = Scrub::new(["tide  7731".into()]);
        assert_eq!(scrub.plain("pass tide  7731!", 14), "pass [secret]!");
        assert_eq!(scrub.plain("pass tide\n 7731!", 14), "pass [secret]!");
        assert_eq!(scrub.plain("the pass is tide  7731", 14), "the pass is [s…");
        // Hidden again, it stays as it is.
        let marked = Scrub::new(["secret".into()]);
        assert_eq!(marked.text(&marked.text("a secret")), "a [secret]");

        // The dots of a field that hides its text are no mark of a secret.
        assert_eq!(scrub.text("••••••"), "••••••");
    }

    #[test]
    fn no_secret_leaves_a_part_of_another() {
        let hidden = |secrets: &[&str], text: &str| {
            let scrub = Scrub::new(secrets.iter().map(|s| (*s).to_owned()));
            scrub.text(text)
        };
        // One within another, whichever was typed first.
        for secrets in [["hunter2", "hunter2!X9"], ["hunter2!X9", "hunter2"]] {
            let told = hidden(&secrets, "hunter2!X9, then hunter2.");
            assert_eq!(told, "[secret], then [secret].");
        }
        // One that begins in another, and one that begins in itself.
        for secrets in [["blue-tide", "tide-7731"], ["tide-7731", "blue-tide"]] {
            assert_eq!(hidden(&secrets, "a blue-tide-7731 b"), "a [secret] b");
        }
        assert_eq!(hidden(&["übüb"], "übübüb!"), "[secret]!");
        // The mark isn't looked at again.
        assert_eq!(
            hidden(&["secret", "hunter2"], "hunter2 secret"),
            "[secret] [secret]"
        );
    }
}
