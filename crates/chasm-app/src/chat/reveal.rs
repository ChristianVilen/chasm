//! Paces a streaming reply's text onto the screen and fades its newest
//! characters in.
//!
//! Deltas arrive as bursts of a dozen or so characters, cut anywhere in a
//! word, every 20 to 35 ms, with stalls of 100 to 200 ms after which
//! several land at once. Shown as they arrive, words pop in. A reveal
//! instead lets the text out at a rate that follows the backlog: it trails
//! the stream by about [`LAG`], so it catches up when far behind, slows
//! down as it nears the end of what has arrived, and rides out stalls.
//! It lets out whole words, holding back one still arriving, and each word
//! fades in over [`FADE`], easing out, so a word is mostly there at once
//! and the newest few settle in behind the edge. No caret follows the
//! text while it fades.
//!
//! The reveal is a prefix of the item's text that every reader of the
//! text takes, so the rows, their parse, find and the minimap agree on
//! what shows. Fades are kept by characters drawn, not by source bytes:
//! Markdown syntax such as a link's destination or `**` draws nothing, so
//! counted in the source a fade would reach back over text already shown.
//! A reply that stops streaming lets out the rest faster, then shows as
//! finished.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chasm_model::{ItemId, ItemStatus};

use super::markdown::Parsed;

/// How far the reveal trails the stream at a steady rate: the backlog is
/// let out at `backlog / LAG` bytes a second.
const LAG: f64 = 0.15;
/// [`LAG`] once the reply has stopped streaming, to let out the rest.
const FLUSH_LAG: f64 = 0.06;
/// The slowest rate, so the last few characters don't crawl.
const MIN_RATE: f64 = 90.;
/// How fast the rate follows the backlog: its time constant.
const RATE_EASE: f64 = 0.06;
/// A backlog past this, as from text that arrived while the window was
/// hidden, is shown at once but for this much.
const MAX_BACKLOG: usize = 1500;
/// How long a revealed word takes to fade in.
pub const FADE: Duration = Duration::from_millis(300);
/// The most characters that fade at once, as when a long stretch is let
/// out in one frame.
const MAX_FADING: usize = 1500;

/// How replies stream in, by `CHASM_STREAM_REVEAL`: `off` shows deltas as
/// they arrive, `pace` reveals text at a steady rate, and `fade`, the
/// default, also fades new words in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Off,
    Pace,
    Fade,
}

/// The mode `CHASM_STREAM_REVEAL` sets. Tests of the rows, which run on a
/// clock the reveals don't follow, see text as it arrives.
pub fn mode() -> Mode {
    if cfg!(test) {
        return Mode::Off;
    }
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("CHASM_STREAM_REVEAL").as_deref() {
        Ok("off") => Mode::Off,
        Ok("pace") => Mode::Pace,
        _ => Mode::Fade,
    })
}

pub struct Reveals {
    mode: Mode,
    #[cfg(test)]
    pub force_full: bool,
    items: HashMap<ItemId, Reveal>,
}

impl Default for Reveals {
    fn default() -> Self {
        Self::new(mode())
    }
}

struct Reveal {
    /// Seen in the current projection.
    observed: bool,
    /// First part in the projected list.
    row: usize,
    /// Observe new text even when the previous backlog is exhausted.
    appended: bool,
    /// A later delta can extend a word already shown in full.
    visible: usize,
    /// Bytes let out, with the fraction of the next.
    pos: f64,
    /// Bytes a second.
    rate: f64,
    /// Length of the text as last seen.
    len: usize,
    /// Whether the item has stopped streaming.
    ended: bool,
    /// The source bytes of the text last parsed and the characters they
    /// draw.
    drawn: Option<(usize, usize)>,
    /// The drawn character each still-fading span starts at, and when it
    /// appeared.
    marks: VecDeque<(usize, Instant)>,
}

/// What of an item's text shows.
pub struct Shown<'a> {
    pub text: &'a str,
    /// The status it shows with: streaming until its text is all out.
    pub status: ItemStatus,
}

impl Reveals {
    /// Fading words already show that the reply is being written.
    pub fn caret(&self) -> bool {
        self.mode != Mode::Fade
    }

    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            #[cfg(test)]
            force_full: false,
            items: HashMap::new(),
        }
    }

    /// Takes note of item `id`'s `text` and `status`, starting a reveal
    /// when it streams, and says what of it shows.
    pub fn observe<'a>(
        &mut self,
        id: &ItemId,
        text: &'a str,
        status: ItemStatus,
        now: Instant,
    ) -> Shown<'a> {
        if self.mode != Mode::Off {
            match self.items.get_mut(id) {
                Some(r) => {
                    r.len = text.len();
                    r.ended = status != ItemStatus::Streaming;
                    if r.pos > r.len as f64 || r.visible > r.len {
                        r.show_all();
                    }
                    let mut start = floor_char_boundary(text, r.visible);
                    let at = r.pos as usize;
                    if at > start {
                        let end = word_end(text, at, !r.ended).max(start);
                        if self.mode == Mode::Fade && end > start {
                            // A skipped backlog settles at a word boundary.
                            let skip = r.len.saturating_sub(MAX_BACKLOG);
                            if skip > start {
                                start = word_end(text, skip, !r.ended).clamp(start, end);
                            }
                            r.mark(text, start, end, now);
                        }
                        r.visible = end;
                    }
                    if status == ItemStatus::Interrupted
                        || (r.ended && !r.needs_frame(self.mode, now))
                    {
                        self.items.remove(id);
                    }
                }
                None if status == ItemStatus::Streaming => {
                    // Text already there when the reply is first seen,
                    // as on opening a session, isn't replayed.
                    let len = text.len();
                    self.items.insert(
                        id.clone(),
                        Reveal {
                            observed: false,
                            row: 0,
                            appended: false,
                            visible: len,
                            pos: len as f64,
                            rate: 0.,
                            len,
                            ended: false,
                            drawn: None,
                            marks: VecDeque::new(),
                        },
                    );
                }
                None => {}
            }
        }
        self.shown(id, text, status)
    }

    /// What of item `id`'s `text` shows, as last observed.
    pub fn shown<'a>(&self, id: &ItemId, text: &'a str, status: ItemStatus) -> Shown<'a> {
        let Some(r) = self.items.get(id) else {
            return Shown { text, status };
        };
        let end = floor_char_boundary(text, r.visible);
        Shown {
            text: &text[..end],
            status: ItemStatus::Streaming,
        }
    }

    pub fn appended(&mut self, id: &ItemId) -> bool {
        #[cfg(test)]
        if self.force_full {
            return false;
        }
        let Some(r) = self.items.get_mut(id) else {
            return false;
        };
        r.appended = true;
        true
    }

    pub fn record_row(&mut self, id: &ItemId, row: usize) {
        if let Some(r) = self.items.get_mut(id) {
            r.observed = true;
            r.row = row;
        }
    }

    pub fn shift_after(&mut self, row: usize, delta: isize) {
        for r in self.items.values_mut().filter(|r| r.row > row) {
            r.row = r.row.checked_add_signed(delta).unwrap();
        }
    }

    pub fn end_projection(&mut self) {
        self.items.retain(|_, r| std::mem::take(&mut r.observed));
    }

    pub fn needs_frame(&self, now: Instant) -> bool {
        self.items.values().any(|r| r.needs_frame(self.mode, now))
    }

    /// Advances the reveals to `now`, `dt` after the last frame. Returns rows whose
    /// visible prefix or status may have changed, last first so that
    /// splitting one leaves the remaining indexes valid.
    pub fn tick(&mut self, now: Instant, dt: Duration) -> Vec<usize> {
        // A long frame, as when the window was hidden, lets out at most
        // the backlog.
        let dt = dt.as_secs_f64();
        let mut rows = Vec::new();
        for r in self.items.values_mut() {
            let before = r.pos as usize;
            let len = r.len as f64;
            if r.len.saturating_sub(r.pos as usize) > MAX_BACKLOG {
                r.pos = (r.len - MAX_BACKLOG) as f64;
                r.marks.clear();
            }
            let backlog = (len - r.pos).max(0.);
            let want = if backlog > 0. {
                let lag = if r.ended { FLUSH_LAG } else { LAG };
                (backlog / lag).max(MIN_RATE)
            } else {
                0.
            };
            r.rate += (want - r.rate) * (1. - (-dt / RATE_EASE).exp());
            if backlog > 0. {
                r.pos = (r.pos + r.rate.max(MIN_RATE) * dt).min(len);
            }
            while r.marks.front().is_some_and(|(_, t)| now - *t >= FADE) {
                r.marks.pop_front();
            }
            // Observation releases the final status after the last fade.
            if std::mem::take(&mut r.appended)
                || r.pos as usize != before
                || (r.ended && !r.needs_frame(self.mode, now))
            {
                rows.push(r.row);
            }
        }
        rows.sort_unstable_by(|a, b| b.cmp(a));
        rows
    }

    /// Takes note of the characters `parsed`, the parse of item `id`'s
    /// shown `text`, draws, for the fades of text let out after it.
    pub fn parsed(&mut self, id: &ItemId, text: &str, parsed: &Parsed) {
        if self.mode != Mode::Fade {
            return;
        }
        if let Some(r) = self.items.get_mut(id)
            && r.drawn.is_none_or(|(len, _)| len != text.len())
        {
            r.drawn = Some((text.len(), parsed.chars()));
        }
    }

    /// How opaque the last characters drawn of item `id`'s shown `text`
    /// are at `now`, the last first, until they are all opaque.
    pub fn fade(&self, id: &ItemId, text: &str, now: Instant) -> Option<Rc<[f32]>> {
        if self.mode != Mode::Fade {
            return None;
        }
        let r = self.items.get(id)?;
        let (_, drawn) = r.drawn.filter(|(len, _)| *len == text.len())?;
        let floor = drawn.saturating_sub(MAX_FADING);
        let mut at = drawn;
        let mut alphas = Vec::new();
        for &(from, appeared) in r.marks.iter().rev() {
            let t = (now - appeared).as_secs_f64() / FADE.as_secs_f64();
            if t >= 1. {
                break;
            }
            let alpha = ease_out(t) as f32;
            while at > from.max(floor) {
                at -= 1;
                alphas.push(alpha);
            }
        }
        (!alphas.is_empty()).then(|| alphas.into())
    }
}

impl Reveal {
    fn mark(&mut self, text: &str, start: usize, end: usize, now: Instant) {
        if text[start..end].trim().is_empty() {
            return;
        }
        // What the text up to `start` draws, from its last parse, which
        // is of just that text unless several steps came between parses.
        let chars = |range: std::ops::Range<usize>| text[range].chars().count();
        let from = match self.drawn {
            Some((len, drawn)) => {
                let len = floor_char_boundary(text, len);
                if len <= start {
                    drawn + chars(len..start)
                } else {
                    drawn.saturating_sub(chars(start..len))
                }
            }
            None => chars(0..start),
        };
        self.marks.push_back((from, now));
    }

    fn needs_frame(&self, mode: Mode, now: Instant) -> bool {
        self.pos < self.len as f64
            || (mode == Mode::Fade && self.marks.back().is_some_and(|(_, t)| now - *t < FADE))
    }

    /// Shows all the text that has arrived, without a fade.
    fn show_all(&mut self) {
        self.visible = self.len;
        self.pos = self.len as f64;
        self.marks.clear();
    }
}

fn ease_out(t: f64) -> f64 {
    1. - (1. - t).powi(3)
}

/// Where the text shown ends with `at` bytes let out: at the end of the
/// word `at` falls inside, or, while more may come, at its start if the word
/// may not have all arrived.
fn word_end(text: &str, at: usize, hold_partial: bool) -> usize {
    if at >= text.len() {
        return text.len();
    }
    let at = floor_char_boundary(text, at);
    // Nothing of the next word is out yet.
    if at == 0 || text[..at].ends_with(char::is_whitespace) {
        return at;
    }
    if let Some(ws) = text[at..].find(char::is_whitespace) {
        return at + ws;
    }
    if !hold_partial {
        return text.len();
    }
    text[..at].rfind(char::is_whitespace).map_or(0, |ws| {
        ws + text[ws..].chars().next().map_or(1, char::len_utf8)
    })
}

fn floor_char_boundary(text: &str, mut ix: usize) -> usize {
    if ix >= text.len() {
        return text.len();
    }
    while !text.is_char_boundary(ix) {
        ix -= 1;
    }
    ix
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> ItemId {
        ItemId::user("reply")
    }

    /// Observes `text` as a projection does, parsing what shows.
    fn observe<'a>(r: &mut Reveals, text: &'a str, status: ItemStatus, now: Instant) -> Shown<'a> {
        let shown = r.observe(&id(), text, status, now);
        let streaming = shown.status == ItemStatus::Streaming;
        let parsed =
            crate::chat::markdown::MarkdownCache::default().get(&id(), shown.text, streaming);
        r.parsed(&id(), shown.text, &parsed);
        shown
    }

    #[test]
    fn reveals_at_a_pace_and_flushes_when_done() {
        let mut r = Reveals::new(Mode::Fade);
        let mut now = Instant::now();
        let frame = Duration::from_millis(8);
        observe(&mut r, "", ItemStatus::Streaming, Instant::now());
        let text = "word ".repeat(60);
        assert_eq!(observe(&mut r, &text, ItemStatus::Streaming, now).text, "");
        for _ in 0..10 {
            now += frame;
            r.tick(now, frame);
            observe(&mut r, &text, ItemStatus::Streaming, now);
        }
        let shown = r.shown(&id(), &text, ItemStatus::Streaming).text.len();
        assert!(shown > 0 && shown < 300, "{shown}");
        assert!(r.fade(&id(), &text[..shown], now).is_some());
        observe(&mut r, &text, ItemStatus::Complete, now);
        for _ in 0..200 {
            now += frame;
            r.tick(now, frame);
            observe(&mut r, &text, ItemStatus::Complete, now);
            if !r.needs_frame(now) {
                break;
            }
        }
        let shown = r.shown(&id(), &text, ItemStatus::Complete);
        assert_eq!(
            (shown.text.len(), shown.status),
            (300, ItemStatus::Complete)
        );
        assert!(r.items.is_empty());
    }

    #[test]
    fn a_large_backlog_still_holds_an_unfinished_word() {
        let mut r = Reveals::new(Mode::Fade);
        let now = Instant::now();
        let text = "a".repeat(2000);
        observe(&mut r, "", ItemStatus::Streaming, now);
        observe(&mut r, &text, ItemStatus::Streaming, now);
        let frame = Duration::from_millis(16);
        r.tick(now + frame, frame);
        assert!(
            observe(&mut r, &text, ItemStatus::Streaming, now + frame)
                .text
                .is_empty()
        );
    }

    #[test]
    fn completing_a_link_does_not_fade_its_label_again() {
        let mut r = Reveals::new(Mode::Fade);
        let now = Instant::now();
        let text = "[hi](https://example.com) ";
        observe(&mut r, "[hi]", ItemStatus::Streaming, now);
        observe(&mut r, text, ItemStatus::Streaming, now);
        let frame = Duration::from_millis(16);
        r.tick(now + frame, frame);
        let shown = observe(&mut r, text, ItemStatus::Streaming, now + frame);
        let parsed = crate::chat::markdown::MarkdownCache::default().get(&id(), shown.text, true);
        let part = &parsed.parts[0];
        assert_eq!(
            chasm_markup_view::part_texts(parsed.block(part), part.part),
            ["hi"]
        );
        assert!(r.fade(&id(), shown.text, now + frame).is_none());
    }

    #[test]
    fn a_resumed_word_waits_for_the_next_tick() {
        for mode in [Mode::Fade, Mode::Pace] {
            let mut r = Reveals::new(mode);
            let now = Instant::now();
            let text = "history continues ";
            observe(&mut r, "hi", ItemStatus::Streaming, now);
            assert_eq!(observe(&mut r, text, ItemStatus::Streaming, now).text, "hi");
            let frame = Duration::from_millis(16);
            r.tick(now + frame, frame);
            let shown = observe(&mut r, text, ItemStatus::Streaming, now + frame);
            assert_eq!(shown.text, "history");
            let fade = r.fade(&id(), shown.text, now + frame);
            assert_eq!(
                fade.as_deref().map(<[f32]>::len),
                (mode == Mode::Fade).then_some(5)
            );
        }
    }

    #[test]
    fn trailing_spaces_do_not_prolong_a_fade() {
        let mut r = Reveals::new(Mode::Fade);
        let now = Instant::now();
        observe(&mut r, "hi", ItemStatus::Streaming, now);
        observe(&mut r, "hi ", ItemStatus::Streaming, now);
        let frame = Duration::from_millis(16);
        r.tick(now + frame, frame);
        observe(&mut r, "hi ", ItemStatus::Streaming, now + frame);
        assert!(!r.needs_frame(now + frame));
    }

    #[test]
    fn stalled_streams_settle_resume_and_finish() {
        use ItemStatus::{Complete, Interrupted, Streaming};
        for mode in [Mode::Fade, Mode::Pace] {
            let mut r = Reveals::new(mode);
            let mut now = Instant::now();
            let frame = Duration::from_millis(16);
            observe(&mut r, "", Streaming, now);
            assert!(!r.needs_frame(now));
            observe(&mut r, "hi", Streaming, now);
            assert!(r.needs_frame(now));
            for _ in 0..2 {
                now += frame;
                r.tick(now, frame);
                observe(&mut r, "hi", Streaming, now);
            }
            assert_eq!(r.shown(&id(), "hi", Streaming).text, "hi");
            assert_eq!(r.needs_frame(now), mode == Mode::Fade);
            assert_eq!(r.fade(&id(), "hi", now).is_some(), mode == Mode::Fade);
            now += FADE;
            r.tick(now, FADE);
            assert!(!r.needs_frame(now));
            assert!(r.items.contains_key(&id()));
            let pause = Duration::from_secs(10);
            now += pause;
            assert!(r.tick(now, pause).is_empty());
            assert_eq!(observe(&mut r, "history", Streaming, now).text, "hi");
            assert!(r.needs_frame(now));
            now += frame;
            r.tick(now, frame);
            assert_eq!(observe(&mut r, "history", Streaming, now).text, "hi");
            assert_eq!(observe(&mut r, "history", Complete, now).status, Streaming);
            for _ in 0..100 {
                if !r.needs_frame(now) {
                    break;
                }
                now += frame;
                r.tick(now, frame);
                observe(&mut r, "history", Complete, now);
            }
            assert!(r.items.is_empty());
            assert_eq!(r.shown(&id(), "history", Complete).status, Complete);
            observe(&mut r, "done", Streaming, now);
            assert_eq!(observe(&mut r, "done", Complete, now).status, Complete);
            assert!(r.items.is_empty());
            observe(&mut r, "", Streaming, now);
            observe(&mut r, "unfinished", Streaming, now);
            let shown = observe(&mut r, "unfinished", Interrupted, now);
            assert_eq!((shown.text, shown.status), ("unfinished", Interrupted));
            assert!(!r.needs_frame(now));
            assert!(r.items.is_empty());
        }
    }

    #[test]
    fn shows_whole_words_and_holds_one_arriving() {
        assert_eq!(word_end("one two three", 5, true), 7);
        assert_eq!(word_end("one two thr", 9, true), 8);
        assert_eq!(word_end("one two thr", 9, false), 11);
        assert_eq!(word_end("one two", 3, true), 3);
        assert_eq!(word_end("on", 1, true), 0);
        assert_eq!(word_end("one two", 0, true), 0);
        assert_eq!(word_end("one two", 4, true), 4);
    }

    #[test]
    fn a_word_fades_as_one() {
        let mut r = Reveals::new(Mode::Fade);
        let mut now = Instant::now();
        observe(&mut r, "", ItemStatus::Streaming, now);
        let text = "alpha beta gamma delta ";
        observe(&mut r, text, ItemStatus::Streaming, now);
        let frame = Duration::from_millis(16);
        for _ in 0..6 {
            now += frame;
            r.tick(now, frame);
            observe(&mut r, text, ItemStatus::Streaming, now);
        }
        let shown = r.shown(&id(), text, ItemStatus::Streaming).text;
        let alphas = r.fade(&id(), shown, now).unwrap();
        let last = shown.split_whitespace().last().unwrap().len();
        assert!(
            alphas[..last].windows(2).all(|w| w[0] == w[1]),
            "{alphas:?}"
        );
    }

    #[test]
    fn closing_markup_does_not_fade_shown_text_again() {
        // Bold, code and links close after their start shows, and a
        // link's destination draws nothing.
        let reply = "Intro line.\n\n- **Smart Markdown list continuation & semantic \
            undo grouping** in `chasm-editor` (t3code: [continuation.ts](https://github.com/\
            example/t3code/blob/main/apps/web/src/composer/continuation.ts), \
            [composer-undo-grouping.ts](https://github.com/example/t3code/blob/main/apps/\
            web/src/composer/composer-undo-grouping.ts))\n- **Auto-continue bullet** done ";
        let mut r = Reveals::new(Mode::Fade);
        let mut now = Instant::now();
        let frame = Duration::from_millis(16);
        observe(&mut r, "", ItemStatus::Streaming, now);
        let mut text = String::new();
        let mut opaque = 0;
        let mut faded = 0;
        let mut chunks = reply.as_bytes().chunks(9);
        for step in 0..400 {
            let status = match chunks.next() {
                Some(chunk) => {
                    text.push_str(std::str::from_utf8(chunk).unwrap());
                    ItemStatus::Streaming
                }
                None => ItemStatus::Complete,
            };
            now += frame;
            r.tick(now, frame);
            let shown = observe(&mut r, &text, status, now);
            if !r.items.contains_key(&id()) {
                break;
            }
            let drawn = crate::chat::markdown::MarkdownCache::default()
                .get(&id(), shown.text, true)
                .chars();
            let fading = r.fade(&id(), shown.text, now).map_or(0, |a| a.len());
            faded = faded.max(fading);
            let now_opaque = drawn.saturating_sub(fading);
            assert!(
                now_opaque >= opaque,
                "step {step}: {opaque} characters were opaque, now {now_opaque} of {:?}",
                shown.text
            );
            opaque = now_opaque;
        }
        assert!(faded > 0);
        assert!(r.items.is_empty());
    }

    #[test]
    fn text_there_when_first_seen_is_not_replayed() {
        let mut r = Reveals::new(Mode::Fade);
        let shown = observe(
            &mut r,
            "already here",
            ItemStatus::Streaming,
            Instant::now(),
        );
        assert_eq!(shown.text, "already here");
    }
}
