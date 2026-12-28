//! Actions: input as a transaction that finds its target, acts, waits for
//! the interface to settle and says what changed.

use serde::{Deserialize, Serialize};

use crate::bound::{LIST_BYTES, MAX_DETAIL, clip_to};
use crate::{
    Actor, Button, Edge, ElementRef, Mods, Node, Orientation, Point, TypedText, Unseen, clip,
    is_default,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Tap {
        target: Target,
        /// How long the finger stays down; a plain tap's time if absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_ms: Option<u32>,
        /// Once more right after, as one double tap. Not with `hold_ms`.
        #[serde(default, skip_serializing_if = "is_default")]
        twice: bool,
    },
    Drag {
        from: Target,
        to: Target,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
        /// The screen edge a system gesture starts from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edge: Option<Edge>,
        /// How long the finger rests on `from` before it goes, at most
        /// [`Action::MAX_REST_MS`]. Not with `edge`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_ms: Option<u32>,
        /// How long it rests where it arrives before it is lifted, at most
        /// [`Action::MAX_REST_MS`], so that nothing flies on. Not with
        /// `edge`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rest_ms: Option<u32>,
        /// Go to this share of the track of `from`, a slider, from 0 to 1.
        /// `to` is `from` again then, and isn't gone to. Not with `edge`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share: Option<f32>,
    },
    /// Two fingers on `target` that part or meet.
    Pinch {
        target: Target,
        /// How much larger what is there is to get, or below 1 smaller:
        /// within [`Action::SCALES`].
        scale: f64,
    },
    /// Enters text exactly as given, into `target` or, without one, the
    /// focused field.
    Type {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
        text: TypedText,
        /// The text takes the place of what the field holds.
        #[serde(default, skip_serializing_if = "is_default")]
        replace: bool,
        /// The text is a secret whatever field it goes into: it is neither
        /// recorded nor shown where the app repeats it.
        #[serde(default, skip_serializing_if = "is_default")]
        secret: bool,
    },
    /// Presses and releases a key, by its HID usage as in
    /// [`crate::InputEvent::Key`].
    Key {
        usage: u16,
        #[serde(default, skip_serializing_if = "Mods::is_empty")]
        mods: Mods,
    },
    Button {
        button: Button,
    },
    Rotate {
        to: Orientation,
    },
    /// Does nothing but wait for the expectation.
    Wait {
        /// What chasmd has just done to the device by another way, which
        /// this waits for the interface to answer. It is recorded with the
        /// action.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Outside>,
    },
}

impl Action {
    pub const MAX_REST_MS: u32 = 10_000;
    pub const SCALES: std::ops::RangeInclusive<f64> = 0.1..=10.0;
}

/// What is done to a device without input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outside {
    Launched { bundle: String },
    OpenedUrl { url: String },
}

/// What an action is aimed at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Target {
    /// An element of a tree read earlier.
    Element(ElementRef),
    /// The one element that matches.
    Match(Selector),
    Point(Point),
}

/// Elements having every property given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Part of what the element says: its label, its value or, whole, its
    /// identifier. Case and runs of white space don't matter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl Selector {
    pub fn identifier(identifier: &str) -> Self {
        Self {
            identifier: Some(identifier.to_owned()),
            ..Self::default()
        }
    }

    pub fn text(text: &str) -> Self {
        Self {
            text: Some(text.to_owned()),
            ..Self::default()
        }
    }

    /// A selector without any property matches nothing.
    pub fn matches(&self, node: &Node) -> bool {
        let element = &node.element;
        *self != Self::default()
            && self.text.as_ref().is_none_or(|t| says(node, t))
            && self.class.as_ref().is_none_or(|c| *c == element.class)
            && (self.identifier.is_none() || self.identifier == element.identifier)
            && (self.label.is_none() || self.label == element.label)
    }
}

/// Whether `c` has no look of its own, but may disguise a text or turn it
/// around.
pub fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{feff}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{fff9}'..='\u{fffb}'
        | '\u{e0000}'..='\u{e007f}')
}

/// `text` as it looks, in lower case with single spaces, for comparing.
pub fn folded(text: &str) -> String {
    let seen: String = (text.chars().filter(|c| !is_invisible(*c)))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<_> = seen.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

/// The share, from 0 to 1, that a text such as `40%` or `40,5 %` tells.
pub fn percent(text: &str) -> Option<f64> {
    let number = text.trim().strip_suffix('%')?.trim_end();
    let share = number.replace(',', ".").parse::<f64>().ok()? / 100.0;
    (0.0..=1.0).contains(&share).then_some(share)
}

fn says(node: &Node, text: &str) -> bool {
    let text = folded(text);
    // The keys of the on-screen keyboard would match any single letter.
    if text.is_empty() || node.kind == "Key" {
        return false;
    }
    let element = &node.element;
    let has = |t: &Option<String>| t.as_ref().is_some_and(|t| folded(t).contains(&text));
    has(&element.label)
        || (!node.is_secure() && has(&node.value))
        || (element.identifier.as_ref()).is_some_and(|i| folded(i) == text)
}

/// What the action should lead to. The action waits for it, up to its
/// limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Expectation {
    Appears(Selector),
    Disappears(Selector),
    Value { of: Selector, is: TypedText },
}

/// What came of an action.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub stop: Stop,
    /// Whether the device got any of the action's input. Anything but
    /// [`Delivered::Nothing`] means that repeating the action isn't safe.
    pub delivered: Delivered,
    /// Whether the expectation was met; `None` if there was none or the
    /// action ended before it could be judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub met: Option<bool>,
    /// All of the action was delivered and nothing the tree shows answered
    /// it. It may have worked without a trace, or the interface may have
    /// ignored it, as one that has just appeared can. Only another look, at
    /// the screen or at [`Self::unseen`], tells whether to repeat it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub unanswered: bool,
    /// Whether text that was entered is in its field now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<Typed>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub diff: TreeDiff,
    /// Areas whose content the tree can't see: what the action changed, or
    /// the element that wasn't found, may be there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unseen: Vec<Unseen>,
    /// Elements that kept changing and weren't waited for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub noisy: Vec<ElementRef>,
    /// Crashes and logged errors since the action began, the first of them,
    /// each once as [`count_errors`] has it.
    /// Of one that came again the text ends with how often, as in `it broke
    /// (3 times)`; read them with [`ActionResult::counted`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// How many times each of them came. Empty from a build that told it in
    /// the text alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub times: Vec<u32>,
}

/// An error, and how many times it came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counted {
    pub text: String,
    pub times: u32,
}

impl Counted {
    fn suffix(&self) -> String {
        match self.times {
            1 => String::new(),
            times => format!(" ({times} times)"),
        }
    }
}

impl ActionResult {
    /// A result that says only why the action stopped.
    pub fn stopped(stop: Stop, delivered: Delivered) -> Self {
        Self {
            stop,
            delivered,
            met: None,
            unanswered: false,
            typed: None,
            diff: TreeDiff::default(),
            unseen: Vec::new(),
            noisy: Vec::new(),
            errors: Vec::new(),
            times: Vec::new(),
        }
    }

    pub fn counted(&self) -> Vec<Counted> {
        let known = self.times.len() == self.errors.len();
        let each = self.errors.iter().enumerate().map(|(i, error)| {
            if !known {
                return counted(error);
            }
            let mut counted = Counted {
                text: error.clone(),
                times: self.times[i],
            };
            if let Some(text) = error.strip_suffix(&counted.suffix()) {
                counted.text = text.to_owned();
            }
            counted
        });
        each.collect()
    }

    pub fn set_errors(&mut self, errors: Vec<Counted>) {
        self.times = errors.iter().map(|e| e.times).collect();
        let told = errors.iter().map(|e| format!("{}{}", e.text, e.suffix()));
        self.errors = told.collect();
    }

    /// Adds those of another action.
    pub fn add_errors(&mut self, of: &Self) {
        let mut errors = self.counted();
        count_errors(&mut errors, of.counted());
        self.set_errors(errors);
    }

    /// Cuts the result to what a message holds.
    pub fn bound(&mut self) {
        const MAX_LISTED: usize = 32;
        self.stop.clip();
        self.diff.bound();
        Unseen::bound(&mut self.unseen);
        self.noisy.truncate(MAX_LISTED);
        self.noisy.iter_mut().for_each(ElementRef::clip);
        let mut errors = self.counted();
        errors.truncate(MAX_LISTED);
        for error in &mut errors {
            let max = MAX_DETAIL - error.suffix().len();
            clip_to(&mut error.text, max);
        }
        self.set_errors(errors);
    }
}

/// Adds `more` to `errors`. What is there already is counted.
pub fn count_errors(errors: &mut Vec<Counted>, more: impl IntoIterator<Item = Counted>) {
    for error in more {
        match errors.iter_mut().find(|e| e.text == error.text) {
            Some(known) => known.times = known.times.saturating_add(error.times),
            None => errors.push(error),
        }
    }
}

/// An error that has how many times it came only in its text, where an app
/// may have written the same.
fn counted(error: &str) -> Counted {
    let count = |e: &str| e.strip_suffix(" times)")?.parse().ok();
    let told = error.rsplit_once(" (");
    let told = told.and_then(|(text, end)| Some((text, count(end)?)));
    let (text, times) = told.unwrap_or((error, 1));
    Counted {
        text: text.to_owned(),
        times,
    }
}

/// What a field shows of the text that was entered into it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Typed {
    /// All of it.
    Exact,
    /// As many characters, in a field that doesn't show which.
    LengthOnly,
    /// Something else, as when the app changed or refused some of it.
    Differs,
    /// The field can't be read anymore.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delivered {
    /// Nothing reached the device.
    Nothing,
    /// Some of it did, or may have.
    Partly,
    All,
}

/// Why an action stopped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stop {
    /// The interface stopped changing.
    Settled,
    /// It was still working, as a spinner shows, at the limit.
    StillBusy,
    /// It was still changing at the limit.
    LimitReached,
    /// It couldn't be read anymore, so what the action led to is unknown.
    Unreadable,
    /// Control went to `by` in the middle of the action.
    TakenOver {
        by: Actor,
    },
    /// [`crate::Request::CancelAct`], or a release of the agent's control.
    Cancelled,
    /// The target is no longer what its [`ElementRef`] describes.
    Stale {
        detail: String,
    },
    NotFound,
    /// Several elements match, and none was chosen.
    Ambiguous {
        matches: u32,
    },
    /// The device can't do this.
    Unavailable {
        why: String,
    },
    Failed {
        error: String,
    },
    /// The shim died during the action. A later one found it unfinished.
    Interrupted,
    /// The device shut down, or the run ended.
    DeviceLost,
}

impl Stop {
    /// Whether all of the action was done, whatever the interface made of
    /// it.
    pub fn ran_its_course(&self) -> bool {
        matches!(
            self,
            Stop::Settled | Stop::StillBusy | Stop::LimitReached | Stop::Unreadable
        )
    }

    fn clip(&mut self) {
        match self {
            Stop::Stale { detail: text }
            | Stop::Unavailable { why: text }
            | Stop::Failed { error: text } => clip(text),
            _ => {}
        }
    }
}

/// How the interface differs from before.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TreeDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Node>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Node>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<Change>,
    /// Elements that only moved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<ElementRef>,
    /// Some were left out to keep the message within its bounds.
    #[serde(default, skip_serializing_if = "is_default")]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub before: Node,
    pub after: Node,
}

impl TreeDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.changed.is_empty()
            && self.moved.is_empty()
    }

    fn bound(&mut self) {
        let one = |node: &mut Node| {
            node.clip();
            node.cost()
        };
        self.truncated |= bound_list(&mut self.added, LIST_BYTES, one);
        self.truncated |= bound_list(&mut self.removed, LIST_BYTES, one);
        self.truncated |= bound_list(&mut self.changed, LIST_BYTES, |c| {
            one(&mut c.before) + one(&mut c.after)
        });
        self.truncated |= bound_list(&mut self.moved, LIST_BYTES / 8, |e| {
            e.clip();
            e.cost()
        });
    }
}

/// Keeps the items that fit in `bytes`. Whether some didn't.
fn bound_list<T>(items: &mut Vec<T>, bytes: usize, mut cost: impl FnMut(&mut T) -> usize) -> bool {
    let mut total = 0;
    let over = items.iter_mut().position(|item| {
        total += cost(item);
        total > bytes
    });
    if let Some(end) = over {
        items.truncate(end);
    }
    over.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(errors: &[&str], times: &[u32]) -> ActionResult {
        ActionResult {
            errors: errors.iter().map(|e| (*e).to_owned()).collect(),
            times: times.to_vec(),
            ..ActionResult::stopped(Stop::Settled, Delivered::All)
        }
    }

    #[test]
    fn errors_that_come_again_are_counted() {
        let mut all = result(&["a", "b (x)"], &[1, 1]);
        all.add_errors(&result(&["a", "b (x)"], &[1, 1]));
        // Of a build that has them in the text alone.
        all.add_errors(&result(&["a (3 times)"], &[]));
        assert_eq!(all.errors, ["a (5 times)", "b (x) (2 times)"]);
        assert_eq!(all.times, [5, 2]);
    }

    #[test]
    fn a_number_in_an_apps_own_error_is_no_count() {
        let mut all = result(&["failed (3 times)"], &[1]);
        all.add_errors(&result(&["failed (4 times)"], &[1]));
        all.add_errors(&result(&["failed (4 times)"], &[1]));
        let told = ["failed (3 times)", "failed (4 times) (2 times)"];
        assert_eq!(
            (all.errors.clone(), all.times.clone()),
            (told.map(Into::into).into(), vec![1, 2])
        );
        all.bound();
        assert_eq!(all.errors, told);
    }

    #[test]
    fn an_error_that_is_cut_keeps_its_count() {
        let long = "x".repeat(MAX_DETAIL);
        let mut all = result(&[&long], &[1]);
        all.add_errors(&result(&[&long], &[1]));
        for _ in 0..2 {
            all.bound();
            assert!(all.errors[0].ends_with("… (2 times)"));
            assert!(all.errors[0].len() <= MAX_DETAIL);
            assert_eq!(all.counted()[0].times, 2);
        }
    }

    #[test]
    fn a_share_is_told_in_the_ways_of_all_languages() {
        for (text, share) in [("40%", 0.4), ("40,5 %", 0.405), (" 100\u{a0}%", 1.0)] {
            assert_eq!(percent(text), Some(share), "{text}");
        }
        for text in ["40", "101%", "-1%", "nan%", "%"] {
            assert_eq!(percent(text), None, "{text}");
        }
    }
}
