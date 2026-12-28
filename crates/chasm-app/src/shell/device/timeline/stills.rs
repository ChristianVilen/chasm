//! Small pictures of past moments, for the chat. They are found and decoded
//! on one thread, a few at a time are kept, and nothing is while none is
//! asked for.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gpui::{App, Global, RenderImage};

/// Pictures kept.
const KEPT: usize = 96;

/// What is known of a moment.
#[derive(Clone, Default)]
pub(crate) struct Then {
    pub still: MomentPicture,
    /// The time of day of the picture, once there is one.
    pub at: Option<u64>,
    /// The crash that the last thing done by then led to, in words. The
    /// system reports it seconds late.
    pub crash: Option<gpui::SharedString>,
}

/// The picture of a moment.
#[derive(Clone, Default)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum MomentPicture {
    There(Arc<RenderImage>),
    /// It was left out of the recording on purpose, and why.
    KeptOut(gpui::SharedString),
    /// It is being looked for.
    Coming,
    /// There is none.
    #[default]
    None,
}

/// A worktree's path, a time of day, and whether the picture is the one once
/// the screen has settled.
type Key = (String, u64, bool);

#[derive(Default)]
struct Stills {
    known: HashMap<Key, Then>,
    /// In the order they were asked for.
    order: VecDeque<Key>,
    #[cfg(target_os = "macos")]
    asks: Option<std::sync::mpsc::Sender<Key>>,
}

impl Global for Stills {}

/// How it was on the device of the worktree at `path` at `wall_ms`, or once
/// the screen `settled` after that. If that isn't known yet the windows are
/// drawn again once it is.
pub(crate) fn then(path: &str, wall_ms: u64, settled: bool, cx: &mut App) -> Then {
    let key = (path.to_owned(), wall_ms, settled);
    if let Some(then) = cx.default_global::<Stills>().known.get(&key) {
        return then.clone();
    }
    if !ask(&key, cx) {
        return Then::default();
    }
    let coming = Then {
        still: MomentPicture::Coming,
        at: None,
        crash: None,
    };
    keep(key, coming.clone(), cx);
    coming
}

/// Makes room for `key` in place of what was asked for longest ago.
fn keep(key: Key, then: Then, cx: &mut App) {
    let stills = cx.default_global::<Stills>();
    stills.known.insert(key.clone(), then);
    stills.order.push_back(key);
    if stills.order.len() > KEPT
        && let Some(old) = stills.order.pop_front()
        && let Some(MomentPicture::There(image)) = stills.known.remove(&old).map(|then| then.still)
    {
        // A window being drawn is off the app's list until it is done.
        cx.defer(move |cx| cx.drop_image(image, None));
    }
}

#[cfg(not(target_os = "macos"))]
fn ask(_: &Key, _: &mut App) -> bool {
    false
}

/// Has the picture looked for. Whether it is.
#[cfg(target_os = "macos")]
fn ask(key: &Key, cx: &mut App) -> bool {
    if cx.global::<Stills>().asks.is_none() {
        let Some(paths) = crate::chat::attachments::paths(cx) else {
            return false;
        };
        let (asks, asked) = std::sync::mpsc::channel();
        let (found, heard) = async_channel::unbounded();
        let work = work::Work::new(paths, found);
        let thread = std::thread::Builder::new().name("device-stills".into());
        if thread.spawn(move || work.run(&asked)).is_err() {
            return false;
        }
        cx.global_mut::<Stills>().asks = Some(asks);
        cx.spawn(async move |cx| {
            while let Ok((key, then)) = heard.recv().await {
                cx.update(|cx| {
                    let known = &mut cx.global_mut::<Stills>().known;
                    // It may have made room for others since.
                    if let Some(slot) = known.get_mut(&key) {
                        *slot = then;
                        cx.refresh_windows();
                    }
                });
            }
        })
        .detach();
    }
    let asks = &cx.global::<Stills>().asks;
    asks.as_ref()
        .is_some_and(|asks| asks.send(key.clone()).is_ok())
}

#[cfg(target_os = "macos")]
mod work {
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
    use std::time::{Duration, Instant};

    use async_channel::Sender;
    use chasm_core::channel::ChannelPaths;
    use chasm_device_capture::{Past, Player};
    use chasm_device_protocol::run::{self, Kept};
    use gpui::RenderImage;

    use super::super::super::follow::MS;
    use super::super::reader::Glance;
    use super::super::story::{Place, Story};
    use super::{Key, MomentPicture, Then};

    /// The longest side of a picture kept.
    const SIDE: u32 = 240;
    /// How long after a time its picture is in the files.
    const WRITTEN: u64 = 6000;
    /// How often to look again for one that isn't there, and for how long.
    const AGAIN: Duration = Duration::from_secs(2);
    const GIVE_UP: Duration = Duration::from_secs(30);
    /// How long after a time the crash that what was done then led to may
    /// still be reported.
    const REPORTED: u64 = 30_000;
    /// What is open is closed when nothing was asked for so long.
    const REST: Duration = Duration::from_secs(10);
    const DECODE: Duration = Duration::from_secs(3);

    pub struct Work {
        paths: ChannelPaths,
        found: Sender<(Key, Then)>,
        kept: Vec<Kept>,
        open: Option<Glance>,
        player: Option<(Player, Receiver<()>)>,
        waiting: Vec<Waiting>,
    }

    struct Waiting {
        due: Instant,
        since: Instant,
        key: Key,
        /// What was found, where only a crash may still come.
        found: Option<(MomentPicture, u64)>,
    }

    impl Work {
        pub fn new(paths: ChannelPaths, found: Sender<(Key, Then)>) -> Self {
            Self {
                paths,
                found,
                kept: Vec::new(),
                open: None,
                player: None,
                waiting: Vec::new(),
            }
        }

        pub fn run(mut self, asked: &Receiver<Key>) {
            loop {
                let next = self.waiting.iter().map(|w| w.due).min();
                let wait = next.map_or(REST, |due| due.saturating_duration_since(Instant::now()));
                match asked.recv_timeout(wait) {
                    Ok(key) => self.serve(key, Instant::now(), None),
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) if next.is_none() => {
                        self.open = None;
                        self.player = None;
                        self.kept.clear();
                        // Until the next is asked for.
                        match asked.recv() {
                            Ok(key) => self.serve(key, Instant::now(), None),
                            Err(_) => return,
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                }
                let now = Instant::now();
                let (due, later) = (self.waiting.drain(..)).partition(|w| w.due <= now);
                self.waiting = later;
                let due: Vec<_> = due;
                for w in due {
                    self.serve(w.key, w.since, w.found);
                }
            }
        }

        fn serve(&mut self, key: Key, since: Instant, found: Option<(MomentPicture, u64)>) {
            let now = chasm_core::clock::system_ms().max(0) as u64;
            let age = now.saturating_sub(key.1);
            let again = |found| Waiting {
                due: Instant::now() + AGAIN,
                since,
                key: key.clone(),
                found,
            };
            let story = (age > WRITTEN).then(|| self.story(&key, now)).flatten();
            // Long after the time, a run that isn't there never will be.
            let settled = age > WRITTEN + GIVE_UP.as_millis() as u64;
            let none = Then::default();
            let Some(story) = story else {
                if since.elapsed() < GIVE_UP && !settled {
                    self.waiting.push(again(found));
                } else if found.is_none() {
                    let _ = self.found.try_send((key, none));
                }
                return;
            };
            let crash = story.crash_after(story.at_wall(key.1));
            let first = found.is_none();
            let Some((still, at)) = found.or_else(|| self.still(&story, &key, now)) else {
                if since.elapsed() < GIVE_UP {
                    self.waiting.push(again(None));
                } else {
                    let _ = self.found.try_send((key, Then { crash, ..none }));
                }
                return;
            };
            if crash.is_none() && age < REPORTED {
                self.waiting.push(again(Some((still.clone(), at))));
            }
            if first || crash.is_some() {
                let _ = self.found.try_send((
                    key,
                    Then {
                        still,
                        at: Some(at),
                        crash,
                    },
                ));
            }
        }

        /// The run there was at the time, as it is known now.
        fn story(&mut self, (worktree, wall, _): &Key, now: u64) -> Option<Arc<Story>> {
            let of = |kept: &&Kept| {
                let end = kept.ended.as_ref().map_or(u64::MAX, |e| e.wall_ms);
                kept.about.worktree.as_ref() == Some(worktree)
                    && (kept.about.since_ms..=end).contains(wall)
            };
            if !self.kept.iter().any(|k| of(&k)) {
                self.kept = run::kept(&self.paths);
            }
            let run = self.kept.iter().find(of)?.clone();
            if self.open.as_ref().is_none_or(|open| open.dir() != run.dir) {
                self.open = Some(Glance::new(run.dir.clone()));
            }
            let late = (wall + REPORTED).min(now.saturating_sub(WRITTEN));
            self.open.as_mut()?.story_until(late.max(*wall))
        }

        /// The picture and its time of day. `None` if it isn't known by `now`.
        fn still(
            &mut self,
            story: &Story,
            (_, wall, settled): &Key,
            now: u64,
        ) -> Option<(MomentPicture, u64)> {
            let mut t = story.at_wall(*wall);
            if *settled {
                t = story.settled(t, story.at_wall(now.saturating_sub(WRITTEN)))?;
            }
            let still = match story.place(t) {
                Place::Picture { film, number } => {
                    let film = &story.films[film];
                    let past = self.decode(&film.index, number)?;
                    Some(small(&past).map_or(MomentPicture::None, MomentPicture::There))
                }
                Place::Gap(gap) if gap.why.is_kept_out() => {
                    Some(MomentPicture::KeptOut(gap.why.says()))
                }
                Place::Gap(_) | Place::Nothing => Some(MomentPicture::None),
            };
            // Not just before the picture came.
            Some((still?, story.wall_ms(t + MS - 1).max(*wall)))
        }

        fn decode(
            &mut self,
            index: &Arc<chasm_device_capture::Index>,
            number: usize,
        ) -> Option<Past> {
            let (player, changed) = self.player.get_or_insert_with(|| {
                let (tell, changed) = mpsc::channel();
                let tell = move || {
                    let _ = tell.send(());
                };
                (Player::new(tell), changed)
            });
            player.show(index, number);
            let until = Instant::now() + DECODE;
            while changed
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .is_ok()
            {
                match player.take() {
                    Some(Ok(past)) if past.exact && past.index.path() == index.path() => {
                        return Some(past);
                    }
                    Some(Err(_)) => return None,
                    _ => {}
                }
            }
            None
        }
    }

    fn small(past: &Past) -> Option<Arc<RenderImage>> {
        let scale = SIDE as f32 / past.width.max(past.height) as f32;
        let side = |v: u32| ((v as f32 * scale.min(1.)) as u32).max(1);
        let [width, height] = [past.width, past.height].map(side);
        let small = image::RgbImage::from_raw(width, height, past.rgb_scaled(width, height)?)?;
        Some(super::super::super::drawable(&small))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, IntoElement, Render, TestAppContext, Window, div, img, prelude::*};

    use super::*;

    /// Asks for another picture whenever it is drawn, as the chat's cards do
    /// while it scrolls.
    struct Cards {
        shows: Arc<RenderImage>,
        asks: usize,
    }

    impl Render for Cards {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            for n in 0..std::mem::take(&mut self.asks) {
                keep(("/w".into(), n as u64, false), Then::default(), cx);
            }
            div().size_full().child(img(self.shows.clone()).size_full())
        }
    }

    #[gpui::test]
    fn a_picture_that_makes_room_leaves_the_atlas(cx: &mut TestAppContext) {
        let pixels = image::RgbaImage::new(4, 4);
        let image = Arc::new(RenderImage::new([image::Frame::new(pixels)]));
        cx.update(|cx| {
            let then = Then {
                still: MomentPicture::There(image.clone()),
                at: None,
                crash: None,
            };
            keep(("/w".into(), u64::MAX, false), then, cx);
        });
        let shows = image.clone();
        let (cards, cx) = cx.add_window_view(|_, _| Cards { shows, asks: 0 });
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&image)));
        cards.update(cx, |cards, cx| {
            let other = image::RgbaImage::new(4, 4);
            cards.shows = Arc::new(RenderImage::new([image::Frame::new(other)]));
            cards.asks = KEPT;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(&image)));
    }
}
