//! Paces a streaming reply's text onto the screen and fades its newest
//! characters in.
//!
//! Deltas arrive as bursts of a dozen or so characters, cut anywhere in a
//! word, every 20 to 35 ms, with stalls of 100 to 200 ms after which
//! several land at once. Shown as they arrive, words pop in. A reveal
//! instead lets the text out at a rate that follows the backlog: it trails
//! the stream by about [`LAG`], so it catches up when far behind, slows
//! down as it nears the end of what has arrived, and rides out stalls.
//! Each character it lets out fades in over [`FADE`], which draws a soft
//! gradient at the edge of the text.
//!
//! The reveal is a prefix of the item's text that every reader of the
//! text takes, so the rows, their parse, find and the minimap agree on
//! what shows. A reply that stops streaming lets out the rest faster, then
//! shows as finished.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chasm_model::{ItemId, ItemStatus};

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
/// How long a revealed character takes to fade in.
pub const FADE: Duration = Duration::from_millis(220);
/// The most characters a fade spans: a fast stream fades each in for
/// less than [`FADE`], so the soft edge stays short.
const FADE_CHARS: usize = 40;

/// How replies stream in, by `CHASM_STREAM_REVEAL`: `off` shows deltas as
/// they arrive, `pace` reveals text at a steady rate, and `fade`, the
/// default, also fades new characters in.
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
    items: HashMap<ItemId, Reveal>,
}

impl Default for Reveals {
    fn default() -> Self {
        Self::new(mode())
    }
}

struct Reveal {
    /// Bytes let out, with the fraction of the next.
    pos: f64,
    /// Bytes a second.
    rate: f64,
    /// Length of the text as last seen.
    len: usize,
    /// Whether the item has stopped streaming.
    ended: bool,
    /// Where `pos` was at recent frames, for the fade: a byte is as old as
    /// the first mark past it.
    marks: VecDeque<(f64, Instant)>,
}

/// What of an item's text shows.
pub struct Shown<'a> {
    pub text: &'a str,
    /// The status it shows with: streaming until its text is all out.
    pub status: ItemStatus,
}

impl Reveals {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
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
                    if status != ItemStatus::Streaming && !r.ended {
                        r.ended = true;
                        // A reply cut off shows what it got at once.
                        if status == ItemStatus::Interrupted {
                            r.show_all(now);
                        }
                    }
                }
                None if status == ItemStatus::Streaming => {
                    // Text already there when the reply is first seen,
                    // as on opening a session, isn't replayed.
                    let len = text.len();
                    self.items.insert(
                        id.clone(),
                        Reveal {
                            pos: len as f64,
                            rate: 0.,
                            len,
                            ended: false,
                            marks: VecDeque::from([(len as f64, now - FADE)]),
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
        let end = floor_char_boundary(text, r.pos as usize);
        Shown {
            text: &text[..end],
            // The caret stays until the text has faded in; a note on a
            // reply cut off shows at once.
            status: match status {
                ItemStatus::Interrupted => status,
                _ => ItemStatus::Streaming,
            },
        }
    }

    /// Advances the reveals to `now`, `dt` after the last frame. Says
    /// whether text was let out, which changes the rows, and whether
    /// another frame is wanted.
    pub fn tick(&mut self, now: Instant, dt: Duration) -> Tick {
        // A long frame, as when the window was hidden, lets out at most
        // the backlog.
        let dt = dt.as_secs_f64();
        let mut tick = Tick::default();
        self.items.retain(|_, r| {
            let len = r.len as f64;
            if r.len.saturating_sub(r.pos as usize) > MAX_BACKLOG {
                r.len -= MAX_BACKLOG;
                r.show_all(now);
                r.len += MAX_BACKLOG;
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
                let before = r.pos as usize;
                r.pos = (r.pos + r.rate.max(MIN_RATE) * dt).min(len);
                r.marks.push_back((r.pos, now));
                tick.advanced |= r.pos as usize != before;
            }
            // The first mark kept is older than the fade.
            while r.marks.get(1).is_some_and(|(_, t)| now - *t >= FADE) {
                r.marks.pop_front();
            }
            let fading = r.marks.back().is_some_and(|(_, t)| now - *t < FADE);
            let keep = r.pos < len || fading || !r.ended;
            tick.active |= keep;
            // A reveal done goes, and its reply shows as it is.
            tick.advanced |= !keep;
            keep
        });
        tick
    }

    /// How opaque the last characters of item `id`'s shown text are at
    /// `now`, the last first, until they are all opaque.
    pub fn fade(&self, id: &ItemId, text: &str, now: Instant) -> Option<Rc<[f32]>> {
        if self.mode != Mode::Fade || chasm_ui::system::reduce_motion() {
            return None;
        }
        let r = self.items.get(id)?;
        let mut alphas = Vec::new();
        for (back, (start, _)) in text.char_indices().rev().enumerate() {
            // A character is as old as the first mark past it; the first
            // mark is older than the fade, so what it passed shows whole.
            let ix = r.marks.partition_point(|(pos, _)| *pos <= start as f64);
            let Some((_, at)) = r.marks.get(ix).filter(|_| ix > 0) else {
                break;
            };
            let age = (now - *at).as_secs_f64() / FADE.as_secs_f64();
            let t = age.max(back as f64 / FADE_CHARS as f64);
            if t >= 1. {
                break;
            }
            alphas.push(ease(t) as f32);
        }
        (!alphas.is_empty()).then(|| alphas.into())
    }
}

impl Reveal {
    /// Shows all the text that has arrived, without a fade.
    fn show_all(&mut self, now: Instant) {
        self.pos = self.len as f64;
        self.marks = VecDeque::from([(self.pos, now - FADE)]);
    }
}

#[derive(Default, Debug, PartialEq)]
pub struct Tick {
    pub advanced: bool,
    pub active: bool,
}

fn ease(t: f64) -> f64 {
    t * t * (3. - 2. * t)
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

    #[test]
    fn reveals_at_a_pace_and_flushes_when_done() {
        let mut r = Reveals::new(Mode::Fade);
        let mut now = Instant::now();
        let frame = Duration::from_millis(8);
        r.observe(&id(), "", ItemStatus::Streaming, Instant::now());
        let text = "a".repeat(300);
        assert_eq!(r.observe(&id(), &text, ItemStatus::Streaming, now).text, "");
        for _ in 0..10 {
            now += frame;
            r.tick(now, frame);
        }
        let shown = r.shown(&id(), &text, ItemStatus::Streaming).text.len();
        assert!(shown > 0 && shown < 300, "{shown}");
        assert!(r.fade(&id(), &text[..shown], now).is_some());
        r.observe(&id(), &text, ItemStatus::Complete, now);
        for _ in 0..200 {
            now += frame;
            if !r.tick(now, frame).active {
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
    fn a_reply_cut_off_shows_at_once() {
        let mut r = Reveals::new(Mode::Fade);
        r.observe(&id(), "", ItemStatus::Streaming, Instant::now());
        let shown = r.observe(
            &id(),
            "hello there",
            ItemStatus::Interrupted,
            Instant::now(),
        );
        assert_eq!(shown.text, "hello there");
    }

    #[test]
    fn text_there_when_first_seen_is_not_replayed() {
        let mut r = Reveals::new(Mode::Fade);
        let shown = r.observe(&id(), "already here", ItemStatus::Streaming, Instant::now());
        assert_eq!(shown.text, "already here");
    }
}
