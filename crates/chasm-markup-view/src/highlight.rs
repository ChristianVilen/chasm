//! Code highlighted off the main thread.
//!
//! A fenced block in a language is drawn by a [`Code`] element. The first
//! time some code is drawn it shows as plain text while its tokens are
//! classified on the background executor; the views that drew it are
//! notified once they are ready, and draw it highlighted from then on. Code
//! in a monospaced font takes the same room either way, so nothing moves.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Element, ElementId, EntityId, Global, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, SharedString, Window,
};
use markup::highlight::{MAX_LEN, Tokens};

use crate::SyntaxColors;
use chasm_ui::inline_text::{Fade, InlineText, Segment, Trailing};
use chasm_ui::selectable::Select;

/// Highlighted code kept before the least recently drawn is dropped.
const CAPACITY: usize = 256;

/// Each language and code's tokens, or the views waiting for them.
#[derive(Default)]
struct HighlightCache {
    entries: HashMap<(SharedString, SharedString), Entry>,
    clock: u64,
    /// Classifications started, and views told one finished, for tests.
    jobs: usize,
    notified: usize,
}

impl Global for HighlightCache {}

struct Entry {
    state: State,
    /// When it was last drawn, by the cache's clock.
    used: Rc<Cell<u64>>,
    /// The code cut into its tokens in the colors last drawn in, shared
    /// by every draw in them.
    drawn: Option<(SyntaxColors, Rc<[Segment]>)>,
}

enum State {
    /// Being classified; these views drew it plain.
    Pending(Vec<EntityId>),
    /// `None` if the language has no grammar.
    Ready(Option<Tokens>),
}

/// How code being drawn stands.
pub enum Lookup {
    /// `None` if the language has no grammar or the code is too long.
    Ready(Option<Tokens>),
    /// Classified on the background executor.
    Pending,
}

/// `text`'s tokens in `lang` as the fenced-code cache has them, starting
/// their classification if no view asked for them before. While they are
/// classified, `view` is drawn again once they are ready.
pub fn lookup(lang: &SharedString, text: &SharedString, view: EntityId, cx: &mut App) -> Lookup {
    let lookup = HighlightCache::lookup(lang, text, cx);
    if let Lookup::Pending = lookup {
        HighlightCache::wait(lang, text, view, cx);
    }
    lookup
}

impl HighlightCache {
    /// `text`'s tokens in `lang`, starting their classification if no
    /// view asked for them before.
    fn lookup(lang: &SharedString, text: &SharedString, cx: &mut App) -> Lookup {
        // A diff side can be a whole file. Don't pin it as a cache key
        // when the classifier would always leave it plain.
        if text.len() > MAX_LEN {
            return Lookup::Ready(None);
        }
        let key = (lang.clone(), text.clone());
        let cache = cx.default_global::<Self>();
        cache.clock += 1;
        let clock = cache.clock;
        if let Some(entry) = cache.entries.get_mut(&key) {
            entry.used.set(clock);
            return match &entry.state {
                State::Ready(tokens) => Lookup::Ready(tokens.clone()),
                State::Pending(_) => Lookup::Pending,
            };
        }
        let entry = Entry {
            state: State::Pending(Vec::new()),
            used: Rc::new(Cell::new(clock)),
            drawn: None,
        };
        cache.entries.insert(key.clone(), entry);
        cache.jobs += 1;
        let job = cx.background_executor().spawn({
            let (lang, text) = key.clone();
            async move { markup::highlight::classify(&lang, &text) }
        });
        cx.spawn(async move |cx| {
            let tokens = job.await;
            cx.update(|cx| {
                let cache = cx.default_global::<Self>();
                let Some(entry) = cache.entries.get_mut(&key) else {
                    return;
                };
                // Code with no grammar draws plain as it did.
                let redraw = tokens.is_some();
                let State::Pending(waiters) =
                    std::mem::replace(&mut entry.state, State::Ready(tokens))
                else {
                    return;
                };
                cache.evict();
                if redraw {
                    cache.notified += waiters.len();
                    for view in waiters {
                        cx.notify(view);
                    }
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
            state: State::Pending(waiters),
            ..
        }) = cache.entries.get_mut(&(lang.clone(), text.clone()))
            && !waiters.contains(&view)
        {
            waiters.push(view);
        }
    }

    /// `code` cut into `tokens`, its tokens, or whole if it has none: the
    /// segments drawn last if they were in the same colors.
    fn drawn(code: &Code, tokens: Option<&Tokens>, cx: &mut App) -> Drawn {
        let Code {
            lang, text, colors, ..
        } = code;
        let cache = cx.default_global::<Self>();
        let entry = cache.entries.get_mut(&(lang.clone(), text.clone()));
        let kept = (entry.as_ref())
            .and_then(|e| e.drawn.as_ref())
            .filter(|(drawn_in, _)| drawn_in == colors)
            .map(|(_, segments)| segments.clone());
        let segments = kept.unwrap_or_else(|| match tokens {
            Some(tokens) => highlighted(text, tokens, colors).into(),
            None => Rc::new([plain(text.clone())]),
        });
        let used = match entry {
            Some(entry) => {
                entry.drawn = Some((colors.clone(), segments.clone()));
                entry.used.clone()
            }
            None => Rc::default(),
        };
        Drawn {
            lang: lang.clone(),
            text: text.clone(),
            colors: colors.clone(),
            segments,
            used,
        }
    }

    /// Notes that code whose entry's `used` this is was drawn now.
    fn touch(used: &Cell<u64>, cx: &mut App) {
        let cache = cx.default_global::<Self>();
        cache.clock += 1;
        used.set(cache.clock);
    }

    /// Past [`CAPACITY`] classified entries, drops the least recently
    /// drawn quarter of them; code being classified stays, so its views
    /// hear when it is.
    fn evict(&mut self) {
        let mut used: Vec<u64> = (self.entries.values())
            .filter(|e| matches!(e.state, State::Ready(_)))
            .map(|e| e.used.get())
            .collect();
        if used.len() <= CAPACITY {
            return;
        }
        used.sort_unstable();
        let cutoff = used[used.len() / 4];
        (self.entries).retain(|_, e| matches!(e.state, State::Pending(_)) || e.used.get() > cutoff);
    }
}

/// Classifications started, and views told one they waited for finished,
/// for tests.
pub fn stats(cx: &mut App) -> (usize, usize) {
    let cache = cx.default_global::<HighlightCache>();
    (cache.jobs, cache.notified)
}

/// Code as an element last drew it, which it draws again without looking
/// its whole text up.
struct Drawn {
    lang: SharedString,
    text: SharedString,
    colors: SyntaxColors,
    segments: Rc<[Segment]>,
    used: Rc<Cell<u64>>,
}

impl Drawn {
    fn is(&self, code: &Code) -> bool {
        self.lang == code.lang && self.text == code.text && self.colors == code.colors
    }
}

/// `text`, code in `lang`, highlighted in `colors` once its tokens are
/// known and plain until then.
pub(crate) struct Code {
    /// Which of its body's texts it is, so what was drawn there last is
    /// found again.
    pub at: usize,
    pub lang: SharedString,
    pub text: SharedString,
    pub colors: SyntaxColors,
    pub select: Option<Select>,
    pub trailing: Option<Trailing>,
    pub fade: Option<Fade>,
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
        Some(ElementId::named_usize("highlighted-code", self.at))
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, (AnyElement, bool)) {
        let id = id.expect("code has an id");
        let (segments, pending) =
            window.with_element_state(id, |last: Option<Option<Drawn>>, _| {
                if let Some(drawn) = last.flatten().filter(|d| d.is(self)) {
                    HighlightCache::touch(&drawn.used, cx);
                    return ((drawn.segments.clone(), false), Some(drawn));
                }
                match HighlightCache::lookup(&self.lang, &self.text, cx) {
                    Lookup::Ready(tokens) => {
                        let drawn = HighlightCache::drawn(self, tokens.as_ref(), cx);
                        ((drawn.segments.clone(), false), Some(drawn))
                    }
                    // Words shape once however often they repeat, where whole
                    // lines would each shape anew.
                    Lookup::Pending => ((words(&self.text).into(), true), None),
                }
            });
        let text = InlineText::new_joined(segments, self.text.clone());
        let text = if pending { text } else { text.keep_shape() };
        let mut text = text
            .selectable(self.select.take())
            .trailing(self.trailing.take())
            .fade(self.fade.take())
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
/// ASCII characters. Other characters count as word characters, so a
/// combining mark shapes with the letter it follows.
fn words(text: &str) -> Vec<Segment> {
    #[derive(PartialEq)]
    enum Class {
        Word,
        Space,
        Other,
    }
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' || !c.is_ascii() && !c.is_whitespace() {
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
        assert_eq!(words("e\u{301}t\u{e9}").len(), 1);
    }

    fn colors(hue: f32) -> SyntaxColors {
        SyntaxColors::new(|_| Some(gpui::hsla(hue, 0.5, 0.5, 1.)))
    }

    #[gpui::test]
    fn oversized_code_stays_plain_without_a_cache_entry_or_job(cx: &mut gpui::TestAppContext) {
        let lang = SharedString::from("rust");
        let text = SharedString::from("x".repeat(MAX_LEN - 1) + "é");
        cx.update(|cx| {
            assert!(matches!(
                HighlightCache::lookup(&lang, &text, cx),
                Lookup::Ready(None)
            ));
            let cache = cx.default_global::<HighlightCache>();
            assert!(cache.entries.is_empty());
            assert_eq!(cache.jobs, 0);

            let at_limit = SharedString::from(" ".repeat(MAX_LEN));
            assert!(matches!(
                HighlightCache::lookup(&lang, &at_limit, cx),
                Lookup::Pending
            ));
        });
        cx.run_until_parked();
    }

    struct Blocks(markup::Document);

    impl gpui::Render for Blocks {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            crate::render(&self.0, &crate::MarkupStyle::github(true), "body", None)
        }
    }

    #[gpui::test]
    fn code_on_screen_is_looked_up_only_once_it_changes(cx: &mut gpui::TestAppContext) {
        let doc = |second: &str| {
            let first = "fn a() { let x = 1; }";
            markup::github::parse(&format!("```rust\n{first}\n```\n\n```rust\n{second}\n```"))
        };
        let (view, cx) = cx.add_window_view(|_, _| Blocks(doc("fn b() {}")));
        cx.run_until_parked();
        // Forgotten, code looked up again would be classified again.
        let forget = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let cache = cx.default_global::<HighlightCache>();
                cache.entries.clear();
                cache.jobs
            })
        };
        let jobs = forget(cx);
        assert_eq!(jobs, 2);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(forget(cx), jobs);
        // Of two blocks, only the one whose text changed is.
        view.update(cx, |view, cx| {
            view.0 = doc("fn b() { let y = 2; }");
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(forget(cx), jobs + 1);
    }

    #[gpui::test]
    fn drawing_again_in_the_same_colors_shares_the_segments(cx: &mut gpui::TestAppContext) {
        let lang = SharedString::from("rust");
        let text = SharedString::from("fn main() { let x = 1; }");
        cx.update(|cx| HighlightCache::lookup(&lang, &text, cx));
        cx.run_until_parked();
        let draw = |hue, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                let Lookup::Ready(Some(tokens)) = HighlightCache::lookup(&lang, &text, cx) else {
                    panic!("not highlighted");
                };
                let code = Code {
                    at: 0,
                    lang: lang.clone(),
                    text: text.clone(),
                    colors: colors(hue),
                    select: None,
                    trailing: None,
                    fade: None,
                };
                HighlightCache::drawn(&code, Some(&tokens), cx).segments
            })
        };
        let first = draw(0.1, cx);
        assert!(first.len() > 1);
        assert!(Rc::ptr_eq(&first, &draw(0.1, cx)));
        let other = draw(0.6, cx);
        assert!(!Rc::ptr_eq(&first, &other));
        assert_eq!(other[0].text, first[0].text);
    }
}
