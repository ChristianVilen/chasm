//! Code highlighted off the main thread.
//!
//! A fenced block in a language is drawn by a [`Code`] element. The first
//! time some code is drawn it shows as plain text while its tokens are
//! classified on the background executor; the views that drew it are
//! notified once they are ready, and draw it highlighted from then on. Code
//! in a monospaced font takes the same room either way, so nothing moves.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gpui::{
    AnyElement, App, Element, ElementId, EntityId, Global, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, SharedString, Window,
};
use markup::highlight::Tokens;

use crate::SyntaxColors;
use chasm_ui::inline_text::{InlineText, Segment};
use chasm_ui::selectable::Select;

/// Highlighted code kept before the least recently drawn is dropped.
const CAPACITY: usize = 256;

/// Each language and code's tokens, or the views waiting for them.
#[derive(Default)]
struct HighlightCache {
    entries: HashMap<(SharedString, u64), Entry>,
    clock: u64,
    /// Classifications started, for tests.
    jobs: usize,
}

impl Global for HighlightCache {}

struct Entry {
    text: SharedString,
    state: State,
    used: u64,
}

enum State {
    /// Being classified; these views drew it plain.
    Pending(Vec<EntityId>),
    /// `None` if the language has no grammar or the code is too long.
    Ready(Option<Tokens>),
}

/// How code a [`Code`] drew stands.
enum Lookup {
    Ready(Option<Tokens>),
    /// Classified on the background executor.
    Pending,
}

impl HighlightCache {
    /// `text`'s tokens in `lang`, starting their classification if no
    /// view asked for them before.
    fn lookup(lang: &SharedString, text: &SharedString, cx: &mut App) -> Lookup {
        let key = (lang.clone(), hash(text));
        let cache = cx.default_global::<Self>();
        cache.clock += 1;
        let clock = cache.clock;
        if let Some(entry) = cache.entries.get_mut(&key)
            && entry.text == *text
        {
            entry.used = clock;
            return match &entry.state {
                State::Ready(tokens) => Lookup::Ready(tokens.clone()),
                State::Pending(_) => Lookup::Pending,
            };
        }
        cache.entries.insert(
            key.clone(),
            Entry {
                text: text.clone(),
                state: State::Pending(Vec::new()),
                used: clock,
            },
        );
        cache.jobs += 1;
        if cache.entries.len() > CAPACITY {
            cache.evict();
        }
        let (lang, text) = (lang.clone(), text.clone());
        let job = cx.background_executor().spawn({
            let text = text.clone();
            async move { markup::highlight::classify(&lang, &text) }
        });
        cx.spawn(async move |cx| {
            let tokens = job.await;
            cx.update(|cx| {
                let cache = cx.default_global::<Self>();
                let Some(entry) = cache.entries.get_mut(&key).filter(|e| e.text == text) else {
                    return;
                };
                let State::Pending(waiters) =
                    std::mem::replace(&mut entry.state, State::Ready(tokens))
                else {
                    return;
                };
                for view in waiters {
                    cx.notify(view);
                }
            });
        })
        .detach();
        Lookup::Pending
    }

    /// Has `view` drawn again once `text` in `lang` is classified.
    fn wait(lang: &SharedString, text: &SharedString, view: EntityId, cx: &mut App) {
        let cache = cx.default_global::<Self>();
        if let Some(Entry {
            text: kept,
            state: State::Pending(waiters),
            ..
        }) = cache.entries.get_mut(&(lang.clone(), hash(text)))
            && kept == text
            && !waiters.contains(&view)
        {
            waiters.push(view);
        }
    }

    /// Drops the least recently drawn quarter of the classified code; code
    /// being classified stays, so its views hear when it is.
    fn evict(&mut self) {
        let mut used: Vec<u64> = (self.entries.values())
            .filter(|e| matches!(e.state, State::Ready(_)))
            .map(|e| e.used)
            .collect();
        if used.is_empty() {
            return;
        }
        used.sort_unstable();
        let cutoff = used[used.len() / 4];
        (self.entries).retain(|_, e| matches!(e.state, State::Pending(_)) || e.used > cutoff);
    }
}

fn hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Classifications started so far, for tests.
pub fn jobs(cx: &mut App) -> usize {
    cx.default_global::<HighlightCache>().jobs
}

/// `text`, code in `lang`, highlighted in `colors` once its tokens are
/// known and plain until then.
pub(crate) struct Code {
    pub lang: SharedString,
    pub text: SharedString,
    pub colors: SyntaxColors,
    pub select: Option<Select>,
}

impl IntoElement for Code {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Code {
    /// The text as drawn, and whether it waits for its tokens.
    type RequestLayoutState = (AnyElement, bool);
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, (AnyElement, bool)) {
        let lookup = HighlightCache::lookup(&self.lang, &self.text, cx);
        let pending = matches!(lookup, Lookup::Pending);
        let segments = match lookup {
            Lookup::Ready(Some(tokens)) => highlighted(&self.text, &tokens, &self.colors),
            Lookup::Ready(None) => vec![plain(self.text.clone())],
            // Words shape once however often they repeat, where whole
            // lines would each shape anew.
            Lookup::Pending => words(&self.text),
        };
        let mut text = InlineText::new(segments)
            .selectable(self.select.take())
            .into_any_element();
        (text.request_layout(window, cx), (text, pending))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        (text, pending): &mut (AnyElement, bool),
        window: &mut Window,
        cx: &mut App,
    ) {
        if *pending {
            HighlightCache::wait(&self.lang, &self.text, window.current_view(), cx);
        }
        text.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        (text, _): &mut (AnyElement, bool),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        text.paint(window, cx);
    }
}

fn plain(text: SharedString) -> Segment {
    Segment {
        text,
        ..Segment::default()
    }
}

/// `text` cut into its tokens, each in its color.
fn highlighted(text: &str, tokens: &Tokens, colors: &SyntaxColors) -> Vec<Segment> {
    let placed = |at: usize, end: usize| plain(SharedString::from(text[at..end].to_owned()));
    let mut segments = Vec::with_capacity(tokens.len() * 2 + 1);
    let mut at = 0;
    for (range, token) in tokens.iter() {
        if at < range.start {
            segments.push(placed(at, range.start));
        }
        let mut token_segment = placed(range.start, range.end);
        colors.style(&mut token_segment, *token);
        segments.push(token_segment);
        at = range.end;
    }
    if at < text.len() || segments.is_empty() {
        segments.push(placed(at, text.len()));
    }
    segments
}

/// `text` cut into runs of word characters, of whitespace and of other
/// characters.
fn words(text: &str) -> Vec<Segment> {
    #[derive(PartialEq)]
    enum Class {
        Word,
        Space,
        Other,
    }
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            Class::Word
        } else if c.is_whitespace() {
            Class::Space
        } else {
            Class::Other
        }
    };
    let mut segments = Vec::new();
    let mut start = 0;
    let mut last = None;
    for (at, c) in text.char_indices() {
        let now = class(c);
        if last.as_ref().is_some_and(|l| *l != now) {
            segments.push(plain(SharedString::from(text[start..at].to_owned())));
            start = at;
        }
        last = Some(now);
    }
    if start < text.len() || segments.is_empty() {
        segments.push(plain(SharedString::from(text[start..].to_owned())));
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_cover_the_text_in_runs() {
        let text = "fn main() {\n    let x_1 = \"s\";\n}";
        let cut: Vec<String> = words(text).iter().map(|s| s.text.to_string()).collect();
        assert_eq!(cut.concat(), text);
        assert_eq!(
            cut[..8],
            ["fn", " ", "main", "()", " ", "{", "\n    ", "let"].map(String::from)
        );
        assert_eq!(words("").len(), 1);
    }
}
