//! Where in a run the pane looks, and moving about in it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_channel::Sender;
use chasm_device_capture::Orientation as Turned;
use chasm_device_protocol::{Actor, Orientation, Request, run};
use gpui::{
    AppContext as _, Bounds, Context, KeyDownEvent, Pixels, SharedString, Task,
    UniformListScrollHandle, px,
};

use super::super::follow::{self, WAITED, shortened};
use super::super::geometry::{Shape, is_landscape};
use super::super::link::Target;
use super::super::rim::Seen;
use super::super::{DeviceEvent, DevicePane};
use super::axis::{Axis, Laid};
use super::band::{Columns, Mark, Room, Tick};
use super::clip::Clip;
use super::playback::{Past, Playback};
use super::reader::{Found, LogRow, Logs, Reader};
use super::runs::{RunsMenu, Saving};
use super::story::{Film, Moment, Place, SECOND, Story, What};

/// How long the line under the device tells of a crash.
const NEWS: Duration = Duration::from_secs(5 * 60);
/// How often what plays moves on.
const TICK: Duration = Duration::from_millis(16);
/// The closest the timeline is looked at, in seconds across.
const CLOSEST: f64 = 0.5;
/// How near a press snaps to a moment.
const SNAP: f32 = 4.;
/// Log lines sent with a moment, before and after it.
const SENT_LINES: (usize, usize) = (40, 15);
/// Moments sent with a moment.
const SENT_MOMENTS: usize = 12;
/// The most text sent with a moment.
const SENT_TEXT: usize = 16 * 1024;

/// The run on the timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Watched {
    pub device_id: String,
    pub run_id: String,
    pub dir: PathBuf,
    /// It goes on.
    pub live: bool,
    /// It was opened from the recordings, in place of the device's own.
    pub past: bool,
}

/// A time of day to look at once the run it was in is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sought {
    wall_ms: u64,
    /// The run on the timeline is known to be the one.
    here: bool,
}

/// A moment for the chat's next message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell::device) struct MomentNote {
    /// A PNG, unless nothing was recorded then, and its file's name.
    pub still: Option<(Vec<u8>, String)>,
    pub text: String,
}

pub(in crate::shell::device) struct Timeline {
    pub(super) run: Option<Watched>,
    pub(super) story: Arc<Story>,
    pub(super) failed: Option<SharedString>,
    reader: Option<Reader>,
    hears: Option<Task<()>>,
    /// Where the pane looks. `None` is live.
    pub(super) at: Option<u64>,
    /// The stretch of the axis on show, from where and how long. `None` is
    /// all of it.
    pub(super) window: Option<(f64, f64)>,
    /// Where times are along the track.
    pub(super) axis: Arc<Axis>,
    /// The end of what was known when the user went there. The run goes on
    /// from it, and it isn't to become part of a quiet stretch under them.
    end_then: Option<u64>,
    pub(super) playback: Playback,
    /// Where the track was painted last.
    pub(super) track: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The user has it open. Without anything recorded yet it can be open
    /// with nothing to look at.
    pub(super) open: bool,
    /// The user asked to look back before it was known what on.
    wanted: bool,
    /// And to mark a clip there.
    clip_wanted: bool,
    /// How much room the last frame had across.
    pub(in crate::shell::device) room: Rc<Cell<Room>>,
    /// What the track shows, kept while it is the same.
    pub(super) columns: Rc<RefCell<Option<Columns>>>,
    /// The time under the pointer.
    pub(super) hover: Option<u64>,
    pub(super) dragging: bool,
    /// The stretch that is being marked for a video.
    pub(super) clip: Option<Clip>,
    pub(super) plays: Option<Task<()>>,
    pub(super) logs_open: bool,
    pub(super) logs: Logs,
    /// The time the log was asked for last.
    logs_asked: Option<u64>,
    pub(super) logs_scroll: UniformListScrollHandle,
    /// The sessions whose agents did something in the run.
    sessions: HashSet<String>,
    /// What to call the agents of the sessions that acted.
    pub(super) names: HashMap<String, SharedString>,
    sought: Option<Sought>,
    pub(in crate::shell::device) menu: Option<RunsMenu>,
    pub(super) kept: Vec<run::Kept>,
    pub(super) looks: Option<Task<()>>,
    /// The crashes up to here in the journal are known to the user, who has
    /// looked back since.
    seen: u64,
    /// Since when an agent's question stands in the place of that news, in
    /// milliseconds of the wall clock. A crash gets no older meanwhile.
    asked: Option<u64>,
    /// When the last question that hid a crash was answered.
    answered: u64,
    /// Until the last crash is no news any more.
    fresh: Option<Task<()>>,
    /// The video that is being saved.
    pub(super) saving: Option<Saving>,
    /// The path of the worktree whose device this is.
    pub(super) worktree: String,
}

impl Timeline {
    /// The picture of the past that is on the screen.
    pub fn shown(&self) -> Option<Past> {
        self.playback.keep()
    }

    /// The last crash of the run that the device is in, while it is news: the
    /// user hasn't looked back since, and it wasn't told of for long.
    pub fn fresh_crash(&self) -> Option<&Moment> {
        let live = self.run.as_ref().is_none_or(|run| !run.past);
        let crash = (self.story.moments.iter()).rfind(|m| matches!(m.what, What::Crash { .. }))?;
        let now = self
            .asked
            .unwrap_or_else(|| crate::sidebar::now_ms() as u64);
        let ago = now.saturating_sub(self.story.wall_ms(crash.t).max(self.answered));
        (live && crash.seq > self.seen && ago < NEWS.as_millis() as u64).then_some(crash)
    }

    /// Draws the pane again once the last crash is no news any more.
    fn age_news(&mut self, cx: &mut Context<DevicePane>) {
        self.fresh = self.fresh_crash().map(|_| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(NEWS).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }

    /// Whether there is one to come, and none until then.
    pub fn awaits_picture(&self) -> bool {
        self.playback.is_awaited()
    }

    pub fn new(changed: Sender<()>, worktree: String) -> Self {
        Self {
            run: None,
            story: Arc::default(),
            failed: None,
            reader: None,
            hears: None,
            at: None,
            window: None,
            axis: Arc::default(),
            end_then: None,
            playback: Playback::new(changed),
            track: Rc::default(),
            open: false,
            wanted: false,
            clip_wanted: false,
            room: Rc::default(),
            columns: Rc::default(),
            hover: None,
            dragging: false,
            clip: None,
            plays: None,
            logs_open: false,
            logs: Logs::default(),
            logs_asked: None,
            logs_scroll: UniformListScrollHandle::new(),
            sessions: HashSet::new(),
            names: HashMap::new(),
            sought: None,
            menu: None,
            kept: Vec::new(),
            looks: None,
            seen: 0,
            asked: None,
            answered: 0,
            fresh: None,
            saving: None,
            worktree,
        }
    }

    /// The stretch of the axis on show: from where, and how long.
    pub(super) fn view(&self) -> (f64, f64) {
        self.window.unwrap_or((0., self.axis.len().max(CLOSEST)))
    }

    /// What the track shows as it is laid out, and how far along it `x` in
    /// the window is.
    pub(super) fn laid_at(&self, x: Pixels) -> Option<(Laid<'_>, f32)> {
        let track = self.track.get()?;
        let width = f32::from(track.size.width);
        let along = f32::from(x - track.left()).clamp(0., width);
        Some((self.axis.lay(self.view(), width), along))
    }

    /// The time at `x` in the window.
    pub(super) fn time_at(&self, x: Pixels) -> Option<u64> {
        let (laid, along) = self.laid_at(x)?;
        Some(laid.t(along))
    }

    /// What a press at `x` is meant for: a moment, if one is near.
    fn meant_at(&self, x: Pixels) -> Option<u64> {
        let t = self.time_at(x)?;
        // All of a break is one.
        match self.axis.quiet_at(t) {
            Some(_) => Some(t),
            None => self.moment_near(x).or(Some(t)),
        }
    }

    fn moment_near(&self, x: Pixels) -> Option<u64> {
        let (laid, along) = self.laid_at(x)?;
        let wide = self.track.get()?.size.width.into();
        let marks = Mark::all(&self.story, &laid, wide);
        // Trouble is what most look for, then what shows on the track.
        let marked = [Tick::Failed, Tick::Done].into_iter().find_map(|tick| {
            (marks.iter())
                .filter(|mark| mark.tick == tick && mark.away(along) <= SNAP)
                .min_by(|a, b| a.away(along).total_cmp(&b.away(along)))
        });
        if let Some(mark) = marked {
            return Some(mark.t);
        }
        (self.story.moments.iter())
            .filter(|m| m.what != What::Screen && Tick::of(m) == Tick::None)
            .map(|m| ((laid.place(m.t) - along).abs(), m.t))
            .filter(|(away, _)| *away <= SNAP)
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, t)| t)
    }

    /// Moves the stretch on show so that `t` is in it.
    fn reveal(&mut self, t: u64) {
        let Some((from, len)) = self.window else {
            return;
        };
        let x = self.axis.x(t);
        if x < from || x > from + len {
            self.set_window(x - len / 2., len);
        }
    }

    pub(super) fn set_window(&mut self, from: f64, len: f64) {
        let all = self.axis.len();
        self.window =
            (len < all).then(|| (from.clamp(0., all - len.max(CLOSEST)), len.max(CLOSEST)));
    }

    /// Whether it plays.
    pub(super) fn is_playing(&self) -> bool {
        self.plays.is_some()
    }

    /// Whether the past is on show and not the device: from the moment on
    /// that another recording is chosen, though there is nothing to see of it
    /// before it is read.
    fn looks_back(&self) -> bool {
        self.at.is_some() || self.run.as_ref().is_some_and(|run| run.past)
    }

    /// Whether there is anything to show a timeline of.
    pub(super) fn is_there(&self) -> bool {
        self.run.is_some() || self.kept.iter().any(|kept| self.is_ours(kept))
    }

    /// Whether it shows.
    pub(super) fn is_open(&self) -> bool {
        self.is_there() && (self.open || self.looks_back())
    }

    /// Whether a recording is of this worktree's device.
    pub(super) fn is_ours(&self, kept: &run::Kept) -> bool {
        let watched = self.run.as_ref();
        kept.about.worktree.as_ref() == Some(&self.worktree)
            || watched.is_some_and(|run| run.device_id == kept.device_id)
    }

    /// What to call who did something.
    pub(super) fn name(&self, actor: &Actor) -> SharedString {
        match actor {
            Actor::User => "You".into(),
            Actor::Agent { session, .. } => {
                (self.names.get(session).cloned()).unwrap_or_else(|| "An agent".into())
            }
        }
    }

    /// `moment` in a sentence, then in ever shorter ones for where that has
    /// no room: long names give way to what was done, and so does who did it
    /// where it wasn't the user. Why something failed stays longest.
    pub(super) fn tellings(&self, moment: &Moment) -> Vec<String> {
        let whole = self.tell(moment).to_string();
        let (actor, says, done) = match &moment.what {
            What::Action {
                actor, says, done, ..
            } => (actor, says, done.as_ref()),
            What::Input { actor, says, .. } => (actor, says, None),
            What::Error {
                process, message, ..
            } => {
                let mut all = vec![whole, format!("{process}: {message}"), message.to_string()];
                all.extend(follow::shorter_links(message));
                return all;
            }
            _ => return vec![whole],
        };
        let mut all = vec![whole.clone()];
        all.extend([24, 16].map(|most| shortened(&whole, most)));
        let bare = match (actor, done.and_then(|d| d.says.as_ref())) {
            (Actor::User, _) => whole,
            // Of a wait nothing else is to be told.
            (_, Some(how)) if says.as_ref() == WAITED => {
                match how.strip_suffix(" didn't appear on the screen") {
                    Some(what) => format!("Waited for {what}, which didn't come"),
                    None => how.to_string(),
                }
            }
            (_, Some(how)) => format!("{}, but {how}", crate::fmt::capitalised(says)),
            (_, None) => crate::fmt::capitalised(says),
        };
        all.extend([24, 16, 10].map(|most| shortened(&bare, most)));
        all.extend([10, 7].map(|most| shortened(&follow::terse(&bare), most)));
        let last = all.last().map(|says| says.replace(['“', '”'], ""));
        // The names tell more than that it was a drag, which can be seen.
        let ends = shortened(says, 10);
        let ends = ends.strip_prefix("dragged “").map(|ends| {
            let ends = ends.replace("” to “", " → ");
            ends.replace('”', "")
        });
        all.extend(last.into_iter().chain(ends));
        if let Some(how) = done.and_then(|d| d.says.as_ref()) {
            let how = crate::fmt::capitalised(how);
            all.extend([60, 16, 10].map(|most| shortened(&how, most)));
            all.push(shortened(&follow::terse(&how), 10));
        }
        all.dedup();
        all
    }

    /// `moment` in a sentence.
    pub(super) fn tell(&self, moment: &Moment) -> SharedString {
        match &moment.what {
            What::Action {
                actor, says, done, ..
            } => {
                let who = self.name(actor);
                match done.as_ref().and_then(|d| d.says.as_ref()) {
                    // What didn't come goes first, for it to be read where
                    // the line is cut short.
                    Some(how) if done.as_ref().is_some_and(|d| d.unmet) => {
                        let who = match actor {
                            Actor::User => "you".into(),
                            Actor::Agent { .. } => match &*who {
                                "The agent" => "the agent".into(),
                                "An agent" => "an agent".into(),
                                _ => who,
                            },
                        };
                        format!("{how} after {who} {says}").into()
                    }
                    Some(how) => format!("{who} {says}, but {how}").into(),
                    None => format!("{who} {says}").into(),
                }
            }
            What::Input { actor, says, .. } => format!("{} {says}", self.name(actor)).into(),
            What::Screen => "The screen changed".into(),
            What::Error {
                process,
                message,
                times,
            } => match times {
                0 | 1 => format!("Error in {process}: {message}").into(),
                times => format!("Error in {process}, {times} times: {message}").into(),
            },
            What::Crash { .. } => moment.crash().unwrap_or_default(),
            What::Note(says) => says.clone(),
        }
    }

    /// The sessions whose agents did something in the run, for each frame.
    pub fn sessions(&self) -> impl Iterator<Item = &str> {
        self.sessions.iter().map(String::as_str)
    }

    fn tell_story(&mut self, story: Arc<Story>) {
        // A run has up to tens of thousands of moments.
        self.sessions = (story.moments.iter())
            .filter_map(|m| match m.actor() {
                Some(Actor::Agent { session, .. }) => Some(session.as_str()),
                _ => None,
            })
            .collect::<HashSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.story = story;
        self.lay_out();
        self.plan_clip();
    }

    fn lay_out(&mut self) {
        let axis = &self.story.axis;
        self.axis = Arc::new(
            self.end_then
                .map_or_else(|| axis.clone(), |t| axis.parted(t)),
        );
    }

    #[cfg(test)]
    pub(super) fn stop_reading(&mut self) {
        self.hears = None;
        self.reader = None;
    }

    pub fn set_names(&mut self, names: HashMap<String, SharedString>) {
        self.names = names;
    }
}

/// `ms` since the Unix epoch in local time, or the epoch if out of range.
pub(super) fn local(ms: u64) -> chrono::DateTime<chrono::Local> {
    crate::usage::local_time(ms as i64).unwrap_or_default()
}

/// `ms` since the Unix epoch as a time of day, with tenths of a second if
/// `exact`.
pub(super) fn time_of_day(ms: u64, exact: bool) -> String {
    let at = local(ms);
    match exact {
        true => format!("{}.{}", at.format("%H:%M:%S"), ms % 1000 / 100),
        false => at.format("%H:%M:%S").to_string(),
    }
}

impl DevicePane {
    /// Looks back on a recording there is nothing of.
    #[cfg(test)]
    pub(in crate::shell::device) fn pretend_past(&mut self, cx: &mut Context<Self>) {
        let run = Watched {
            device_id: "d1".into(),
            run_id: "r0".into(),
            dir: PathBuf::from("/nowhere"),
            live: false,
            past: true,
        };
        self.watch(Some(run), cx);
    }

    /// Whether what is shown is the past, or a run of the past.
    pub(in crate::shell::device) fn looking_back(&self) -> bool {
        self.timeline.looks_back()
    }

    /// Follows the run `target`, or none, unless the user has another open.
    pub(in crate::shell::device) fn follow_run(
        &mut self,
        target: Option<&Target>,
        cx: &mut Context<Self>,
    ) {
        let timeline = &mut self.timeline;
        let run = target.and_then(|target| {
            Some(Watched {
                device_id: target.device_id.clone(),
                run_id: target.run_id.clone(),
                dir: run::run_dir(&self.paths, &target.device_id, &target.run_id).ok()?,
                live: true,
                past: false,
            })
        });
        match (&mut timeline.run, run) {
            (Some(open), _) if open.past => {}
            // It is over, or is about to be; it can be looked at still.
            (Some(open), None) => {
                open.live = false;
                if let Some(reader) = &timeline.reader {
                    reader.set_live(false);
                }
            }
            (Some(open), Some(run)) if open.dir == run.dir => {
                open.live = true;
                if let Some(reader) = &timeline.reader {
                    reader.set_live(true);
                }
            }
            // The device runs anew. What the user looks at stays until they go
            // back to it.
            (Some(open), Some(_)) if timeline.at.is_some() => {
                (open.live, open.past) = (false, true);
                if let Some(reader) = &timeline.reader {
                    reader.set_live(false);
                }
            }
            (_, Some(run)) => {
                let sought = timeline.sought;
                self.watch(Some(run), cx);
                if let Some(Sought { wall_ms, .. }) = sought {
                    // It may be in this run, or in one before it.
                    self.seek(wall_ms, cx);
                    if self.timeline.looks.is_none() {
                        self.look_for_runs(cx);
                    }
                }
            }
            (None, None) => {}
        }
    }

    /// Puts `run` on the timeline, from its end.
    pub(super) fn watch(&mut self, run: Option<Watched>, cx: &mut Context<Self>) {
        let timeline = &mut self.timeline;
        timeline.at = None;
        timeline.plays = None;
        timeline.playback.rest();
        timeline.end_then = None;
        timeline.tell_story(Arc::default());
        timeline.failed = None;
        timeline.seen = 0;
        timeline.answered = 0;
        timeline.fresh = None;
        timeline.window = None;
        timeline.hover = None;
        timeline.dragging = false;
        timeline.clip = None;
        timeline.logs = Logs::default();
        timeline.logs_asked = None;
        timeline.sought = None;
        timeline.reader = None;
        timeline.hears = None;
        timeline.run = run;
        if let Some(run) = &timeline.run {
            let (reader, found) = Reader::open(run.dir.clone(), run.live);
            reader.show(self.shown);
            timeline.reader = Some(reader);
            timeline.hears = Some(cx.spawn(async move |this, cx| {
                while let Ok(found) = found.recv().await {
                    if this.update(cx, |this, cx| this.found(found, cx)).is_err() {
                        return;
                    }
                }
            }));
        }
        cx.notify();
    }

    pub(super) fn found(&mut self, found: Found, cx: &mut Context<Self>) {
        let timeline = &mut self.timeline;
        match found {
            Found::Story(story) => {
                let first = timeline.story.is_empty();
                timeline.tell_story(story);
                timeline.failed = None;
                timeline.age_news(cx);
                let past = timeline.run.as_ref().is_some_and(|run| run.past);
                if past && timeline.story.is_empty() {
                    timeline.clip_wanted = false;
                    timeline.failed = Some("Nothing was recorded".into());
                }
                let sought = timeline.sought;
                if self.look_at_sought(cx) {
                    return;
                }
                if !self.timeline.story.is_empty() && std::mem::take(&mut self.timeline.wanted) {
                    self.look_back_once_known(cx);
                    return self.clip_if_wanted(cx);
                }
                let timeline = &mut self.timeline;
                if first && past && timeline.at.is_none() {
                    // Before its first picture there is little to see.
                    let film = timeline.story.films.first().map(|film| film.t0);
                    let start = film.unwrap_or(timeline.story.start);
                    self.look_at(start, cx);
                    // Until the run is read as far as that.
                    self.timeline.sought = sought;
                    return self.clip_if_wanted(cx);
                }
                // What it was may be known only now.
                self.find_picture();
                self.find_logs();
            }
            Found::Logs(logs) => {
                timeline.logs = logs;
                let at = timeline.logs.current();
                timeline
                    .logs_scroll
                    .scroll_to_item(at, gpui::ScrollStrategy::Center);
            }
            Found::Failed(why) => {
                timeline.failed = Some(why);
                timeline.clip_wanted = false;
            }
        }
        cx.notify();
    }

    /// Whether the timeline can be seen; nothing is read or decoded while
    /// it can't.
    pub(in crate::shell::device) fn show_timeline(&mut self, shown: bool, cx: &mut Context<Self>) {
        let timeline = &mut self.timeline;
        if let Some(reader) = &timeline.reader {
            reader.show(shown);
        }
        match shown {
            true => {
                self.find_picture();
                self.look_for_runs(cx);
            }
            false => {
                timeline.plays = None;
                timeline.end_drag();
                timeline.hover = None;
                timeline.playback.pause();
            }
        }
    }

    /// Lets go of the device, if it is what is shown, for the past to be.
    pub(super) fn leave_for_past(&mut self, cx: &mut Context<Self>) {
        if !self.looking_back() {
            self.end_inspection(cx);
            self.leave_live(cx);
        }
    }

    /// Shows what was at `t`. The device goes on meanwhile and gets none of
    /// what the user does here.
    pub(super) fn look_at(&mut self, t: u64, cx: &mut Context<Self>) {
        if self.timeline.story.is_empty() {
            return;
        }
        let shown = (!self.looking_back()).then(|| self.keep_live());
        self.leave_for_past(cx);
        let story = &self.timeline.story;
        let t = t.clamp(story.start, story.end);
        // The track shows them all, in red.
        self.timeline.seen = story.moments.last().map_or(0, |m| m.seq);
        self.timeline.sought = None;
        self.timeline.open = true;
        self.timeline.at = Some(t);
        if t == story.end && self.timeline.end_then != Some(t) {
            self.timeline.end_then = Some(t);
            self.timeline.lay_out();
        }
        self.timeline.reveal(t);
        if let Some(shown) = shown {
            // The device's screen is of the end of what is known.
            let end = self.timeline.story.end;
            self.kept = shown.filter(|_| !self.timeline.story.keeps_out(t, end));
        }
        self.find_picture();
        self.find_logs();
        cx.notify();
    }

    /// Hears of an agent's question that stands since `asked`, or of none.
    pub(in crate::shell::device) fn heed_ask(
        &mut self,
        asked: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let timeline = &mut self.timeline;
        if timeline.asked == asked {
            return;
        }
        if asked.is_none() && timeline.fresh_crash().is_some() {
            timeline.answered = crate::sidebar::now_ms() as u64;
        }
        timeline.asked = asked;
        timeline.age_news(cx);
    }

    /// Looks back at the crash the line under the device tells of.
    pub(in crate::shell::device) fn look_at_crash(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.timeline.fresh_crash().map(|m| m.t) {
            self.look_at(t, cx)
        }
    }

    /// Goes back to what the device shows now.
    pub(in crate::shell::device) fn go_live(&mut self, cx: &mut Context<Self>) {
        let shown = self.looking_back().then(|| self.keep_past());
        let timeline = &mut self.timeline;
        (timeline.open, timeline.wanted) = (false, false);
        timeline.clip_wanted = false;
        timeline.menu = None;
        timeline.leave_clip();
        timeline.at = None;
        timeline.hover = None;
        timeline.plays = None;
        timeline.sought = None;
        timeline.end_then = None;
        timeline.lay_out();
        timeline.playback.rest();
        if timeline.run.as_ref().is_some_and(|run| run.past) {
            self.watch(None, cx);
            let target = self.target().cloned();
            self.follow_run(target.as_ref(), cx);
        }
        if let Some(shown) = shown {
            self.kept = Some(shown);
            self.await_picture(cx);
        }
        self.find_logs();
        cx.notify();
    }

    /// Opens the timeline at the end of what is recorded, or goes from
    /// there back to live.
    pub(in crate::shell::device) fn toggle_looking_back(&mut self, cx: &mut Context<Self>) {
        match self.timeline.is_open() {
            true => self.go_live(cx),
            false => {
                self.timeline.open = true;
                cx.notify();
                let story = &self.timeline.story;
                let trouble = story.moments.iter().rfind(|m| m.is_trouble());
                // A crash just now is what one wants to look at.
                let recent = trouble.filter(|m| story.end - m.t < 30 * SECOND);
                self.look_at(recent.map_or(story.end, |m| m.t), cx)
            }
        }
    }

    /// Looks back once there is something to look at. A pane just opened
    /// knows neither its device nor its recordings yet.
    pub(in crate::shell::device) fn look_back_once_known(&mut self, cx: &mut Context<Self>) {
        if self.looking_back() {
            return;
        }
        if self.timeline.story.is_empty() {
            self.timeline.wanted = true;
            return self.look_for_runs(cx);
        }
        self.toggle_looking_back(cx);
    }

    /// Looks back and marks a clip, as soon as there is something to mark.
    pub(in crate::shell::device) fn clip_once_known(&mut self, cx: &mut Context<Self>) {
        self.timeline.clip_wanted = true;
        self.look_back_once_known(cx);
        self.clip_if_wanted(cx);
    }

    fn clip_if_wanted(&mut self, cx: &mut Context<Self>) {
        if self.timeline.at.is_some()
            && !self.timeline.story.is_empty()
            && std::mem::take(&mut self.timeline.clip_wanted)
            && self.timeline.clip.is_none()
        {
            self.stop_playing();
            self.begin_clip(cx);
        }
    }

    /// Looks at the time of day `wall_ms`, once the run it was in is found
    /// and read. A pane just opened knows neither its device nor its
    /// recordings yet.
    pub(in crate::shell::device) fn look_at_wall(&mut self, wall_ms: u64, cx: &mut Context<Self>) {
        self.seek(wall_ms, cx);
        if !self.look_at_sought(cx) && !self.open_sought(cx) {
            // It says so if it is nowhere.
            self.look_for_runs(cx);
        }
    }

    fn seek(&mut self, wall_ms: u64, cx: &mut Context<Self>) {
        let here = false;
        self.timeline.sought = Some(Sought { wall_ms, here });
        cx.notify();
    }

    /// Goes to the time sought if the run on the timeline is read as far.
    /// Whether it is.
    fn look_at_sought(&mut self, cx: &mut Context<Self>) -> bool {
        let timeline = &self.timeline;
        let Some(Sought { wall_ms, here }) = timeline.sought else {
            return false;
        };
        let story = &timeline.story;
        // A run is read from a little after it was begun to a little before
        // it was over.
        let over = timeline.run.as_ref().is_some_and(|run| !run.live);
        let near = || story.at_wall(wall_ms).max(story.start);
        let near = (here && !story.is_empty())
            .then(near)
            .filter(|t| over || *t <= story.end);
        let Some(t) = story.holds(wall_ms).or(near) else {
            return false;
        };
        self.look_at(t, cx);
        true
    }

    /// Opens the recording that has the time sought, unless it is open.
    /// Whether there is one among those known.
    fn open_sought(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(Sought { wall_ms, .. }) = self.timeline.sought else {
            return false;
        };
        let run = (self.timeline.kept.iter()).find(|kept| {
            let end = kept.ended.as_ref().map_or(u64::MAX, |e| e.wall_ms);
            self.timeline.is_ours(kept) && (kept.about.since_ms..=end).contains(&wall_ms)
        });
        let Some(kept) = run.cloned() else {
            return false;
        };
        if self.timeline.run.as_ref().is_none_or(|r| r.dir != kept.dir) {
            self.open_kept(&kept, cx);
        }
        let here = true;
        self.timeline.sought = Some(Sought { wall_ms, here });
        self.look_at_sought(cx);
        true
    }

    /// Goes on to the time sought now that all recordings are known.
    pub(super) fn runs_known(&mut self, cx: &mut Context<Self>) {
        // A device that runs tells its story by itself.
        if self.timeline.run.is_none() && std::mem::take(&mut self.timeline.wanted) {
            let ours = (self.timeline.kept.iter()).filter(|kept| self.timeline.is_ours(kept));
            match ours.max_by_key(|kept| kept.about.since_ms).cloned() {
                Some(last) => self.open_kept(&last, cx),
                None => {
                    self.timeline.clip_wanted = false;
                    self.fail("Nothing is recorded of a device here yet.", cx)
                }
            }
        }
        if self.timeline.sought.is_some() && !self.open_sought(cx) {
            self.timeline.sought = None;
            self.fail("Nothing of that time is recorded anymore.", cx);
        }
    }

    /// The device's run, if it has one.
    pub(in crate::shell::device) fn target(&self) -> Option<&Target> {
        match &self.lease {
            super::super::lease::Lease::Running(target) => Some(target),
            _ => None,
        }
    }

    fn find_picture(&mut self) {
        let timeline = &mut self.timeline;
        let Some(t) = timeline.at.filter(|_| self.shown) else {
            return;
        };
        match timeline.story.place(t) {
            Place::Picture { film, number } => {
                let shown = (timeline.playback.shown()).and_then(|(path, number)| {
                    let film = (timeline.story.films.iter()).find(|f| f.index.path() == path)?;
                    Some(film.t0 + film.index.time_ns(number)?)
                });
                if shown.is_none_or(|from| timeline.story.keeps_out(from, t)) {
                    timeline.playback.clear();
                }
                let rough = timeline.dragging;
                (timeline.playback).show(&timeline.story.films[film], number, rough)
            }
            // Never what was before or after it.
            Place::Gap(_) | Place::Nothing => {
                timeline.playback.clear();
                self.kept = None;
            }
        }
    }

    fn find_logs(&mut self) {
        let timeline = &mut self.timeline;
        if !timeline.logs_open {
            return;
        }
        let t = timeline.at.unwrap_or(timeline.story.end);
        if timeline.logs_asked != Some(t)
            && let Some(reader) = &timeline.reader
        {
            timeline.logs_asked = Some(t);
            reader.logs(t);
        }
    }

    pub(super) fn toggle_logs(&mut self, cx: &mut Context<Self>) {
        let timeline = &mut self.timeline;
        timeline.logs_open = !timeline.logs_open;
        timeline.logs_asked = None;
        self.find_logs();
        cx.notify();
    }

    /// The shape of the screen in the picture looked at.
    pub(in crate::shell::device) fn past_shape(&self) -> Shape {
        let story = &self.timeline.story;
        let film = self.past_film();
        let screen = (story.screens.iter())
            .find(|screen| film.is_some_and(|film| film.screen == screen.id))
            .or(story.screens.last());
        let shape = screen.and_then(Shape::of).unwrap_or(self.shape);
        match self.timeline.playback.size() {
            Some((width, height)) => shape.turned_as(width, height),
            // The screen is known as it was last.
            None => match film.map(|film| is_landscape(film.orientation)) {
                Some(true) => shape.turned_as(2, 1),
                Some(false) => shape.turned_as(1, 2),
                None => shape,
            },
        }
    }

    /// The video of the picture on the screen, or of the one to come: before
    /// the first there is, that one.
    fn past_film(&self) -> Option<&Film> {
        let films = &self.timeline.story.films;
        match self.timeline.playback.path() {
            Some(path) => films.iter().find(|film| film.index.path() == path),
            None => {
                let first = films.iter().min_by_key(|film| film.t0)?;
                self.timeline.at.filter(|at| *at < first.t0).map(|_| first)
            }
        }
    }

    /// The model and system of the device on the screen: that of the
    /// recording that is open, or else the worktree's own.
    pub(in crate::shell::device) fn shown_kind(&self) -> (SharedString, SharedString) {
        let timeline = &self.timeline;
        let run = timeline.run.as_ref().filter(|_| self.looking_back());
        run.and_then(|run| timeline.kept.iter().find(|kept| kept.dir == run.dir))
            .map(|kept| &kept.about)
            .filter(|about| !about.model.is_empty())
            .map(|about| (about.model.clone().into(), about.system.clone().into()))
            .unwrap_or_else(|| self.kind())
    }

    /// Whose screen the picture looked at is of.
    pub(in crate::shell::device) fn past_seen(&self) -> Seen {
        let story = &self.timeline.story;
        let film = self.past_film();
        Seen {
            model: match story.model.is_empty() {
                true => self.kind().0,
                false => story.model.clone().into(),
            },
            screen: match film {
                Some(film) => film.screen,
                None => story.screens.last().map_or(0, |s| s.id),
            },
            orientation: film.map(|film| match film.orientation {
                Orientation::Portrait => Turned::Portrait,
                Orientation::PortraitUpsideDown => Turned::PortraitUpsideDown,
                Orientation::LandscapeLeft => Turned::LandscapeLeft,
                Orientation::LandscapeRight => Turned::LandscapeRight,
            }),
        }
    }

    /// What was done at the time looked at, over its picture.
    pub(in crate::shell::device) fn past_shapes(&self, cx: &gpui::App) -> Vec<follow::Shape> {
        let timeline = &self.timeline;
        let story = &timeline.story;
        let Some(t) = timeline.at else {
            return Vec::new();
        };
        if !matches!(story.place(t), Place::Picture { .. }) {
            return Vec::new();
        }
        let look = follow::Look {
            t,
            back: true,
            still: !timeline.is_playing() || cx.reduce_motion(),
        };
        story.deeds.shapes(look).0
    }

    /// Paints the picture looked at.
    pub(in crate::shell::device) fn past_painter(
        &self,
    ) -> impl FnOnce(Bounds<Pixels>, &crate::shell::device::fitting::Fitting, &mut gpui::Window) + 'static
    {
        self.timeline.playback.painter()
    }

    pub(in crate::shell::device) fn take_past(&mut self) {
        self.timeline.playback.take();
    }

    /// Whether anything is recorded, or was, to look at.
    pub(in crate::shell::device) fn has_past(&self) -> bool {
        self.looking_back() || self.timeline.is_there()
    }

    // Moving about.

    pub(super) fn step(&mut self, ahead: bool, cx: &mut Context<Self>) {
        self.timeline.plays = None;
        let at = self.timeline.at.unwrap_or(self.timeline.story.end);
        let to = self.timeline.story.step(at, ahead);
        self.look_at(to, cx);
    }

    pub(super) fn step_moment(&mut self, ahead: bool, cx: &mut Context<Self>) {
        self.timeline.plays = None;
        let story = &self.timeline.story;
        let at = self.timeline.at.unwrap_or(story.end);
        let ends = if ahead { story.end } else { story.start };
        let to = story.step_moment(at, ahead).map_or(ends, |m| m.t);
        self.look_at(to, cx);
    }

    pub(super) fn play(&mut self, cx: &mut Context<Self>) {
        if self.timeline.plays.take().is_some() {
            return cx.notify();
        }
        let Some(at) = self.timeline.at else { return };
        let (start, end) = self.timeline.plays_over();
        // The end's own handle shows the last picture, with nothing after it.
        if at < start || at.saturating_add(1) >= end {
            self.look_at(start, cx);
        }
        // Along the axis, on which a time without anything takes none.
        self.timeline.plays = Some(cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(TICK).await;
                let now = Instant::now();
                let gone = now.duration_since(last).as_secs_f64();
                last = now;
                let on = this.update(cx, |this, cx| {
                    let Some(at) = this.timeline.at else {
                        return false;
                    };
                    let axis = &this.timeline.axis;
                    let to = axis.t(axis.x(at) + gone).max(at + 1);
                    let (_, end) = this.timeline.plays_over();
                    let on = to < end;
                    this.look_at(to.min(end), cx);
                    if !on {
                        this.timeline.plays = None;
                    }
                    on
                });
                if !matches!(on, Ok(true)) {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// What the keyboard does while looking back. Whether it is a key of
    /// the timeline.
    pub(in crate::shell::device) fn timeline_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        let mods = &key.modifiers;
        if mods.control || mods.alt || mods.platform || mods.function {
            return false;
        }
        if self.clip_key(key.key.as_str(), mods.shift, cx) {
            return true;
        }
        match (key.key.as_str(), mods.shift) {
            ("left", false) => self.step(false, cx),
            ("right", false) => self.step(true, cx),
            ("left", true) => self.step_moment(false, cx),
            ("right", true) => self.step_moment(true, cx),
            ("home", _) => self.look_at(self.timeline.story.start, cx),
            ("end", _) => self.look_at(self.timeline.story.end, cx),
            ("space", false) if !event.is_held => self.play(cx),
            ("space", false) => {}
            ("escape", false) => self.go_live(cx),
            _ => return false,
        }
        true
    }

    // The pointer on the track.

    pub(super) fn press_track(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.timeline.plays = None;
        if self.take_handle(x, cx) {
            return;
        }
        if let Some(t) = self.timeline.meant_at(x) {
            self.look_at(t, cx);
        }
        // From here on the picture follows the hand.
        self.timeline.dragging = true;
    }

    pub(super) fn drag_track(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self.drag_handle(x, cx) {
            return;
        }
        if let Some(t) = self.timeline.time_at(x) {
            self.timeline.hover = Some(t);
            self.look_at(t, cx);
        }
    }

    pub(super) fn stop_playing(&mut self) {
        self.timeline.plays = None;
    }

    pub(super) fn hover_track(&mut self, x: Option<Pixels>, cx: &mut Context<Self>) {
        let hover = x.and_then(|x| self.timeline.meant_at(x));
        if self.timeline.hover != hover {
            self.timeline.hover = hover;
            cx.notify();
        }
    }

    /// Zooms by `factor` around `x`.
    pub(super) fn zoom_track(&mut self, factor: f64, x: Pixels, cx: &mut Context<Self>) {
        let (from, len) = self.timeline.view();
        let at = self.timeline.laid_at(x).map(|(laid, along)| laid.x(along));
        let Some(at) = at else { return };
        let part = ((at - from) / len).clamp(0., 1.);
        let new = (len / factor).max(CLOSEST);
        self.timeline.set_window(from + part * (len - new), new);
        cx.notify();
    }

    pub(super) fn pan_track(&mut self, by: Pixels, cx: &mut Context<Self>) {
        let laid = self.timeline.laid_at(px(0.)).map(|(laid, _)| laid);
        let (Some(laid), Some((from, len))) = (laid, self.timeline.window) else {
            return;
        };
        let by = laid.length(by.into());
        self.timeline.set_window(from - by, len);
        cx.notify();
    }

    // The recording.

    /// Why the recording can't be paused, or gone on with.
    pub(super) fn pause_blocked(&self) -> Option<&'static str> {
        if !self.phase().is_live() {
            Some("The device isn't running")
        } else {
            None
        }
    }

    pub(super) fn is_paused(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.paused)
    }

    pub(super) fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if let Some(why) = self.pause_blocked() {
            return self.fail(why, cx);
        }
        let paused = !self.is_paused();
        if let Some(link) = &self.link {
            link.send(Request::Pause { paused });
        }
    }

    // To the chat and the changes.

    /// Shows the turn that did the last thing before where the pane looks,
    /// or the files it changed.
    pub(super) fn show_cause(&mut self, files: bool, cx: &mut Context<Self>) {
        let story = &self.timeline.story;
        let cause = self.timeline.at.and_then(|t| story.agent_before(t));
        if let Some((moment, session)) = cause {
            cx.emit(DeviceEvent::Turn {
                session: session.to_owned(),
                wall_ms: story.wall_ms(moment.t),
                files,
            });
        }
    }

    /// Gives the moment to the chat: a still, what was done around it, and
    /// the log.
    pub(super) fn send_moment(&mut self, cx: &mut Context<Self>) {
        let timeline = &self.timeline;
        let (Some(t), Some(run)) = (timeline.at, &timeline.run) else {
            return;
        };
        let story = timeline.story.clone();
        let told = self.describe_moment(&story, t);
        let journal = run.dir.join(run::JOURNAL_DIR);
        #[cfg(target_os = "macos")]
        let still = match story.place(t) {
            Place::Picture { .. } => match timeline.playback.still() {
                Some(still) => Some(still),
                None => {
                    return self.fail("The picture isn't there yet. Try again.", cx);
                }
            },
            _ => None,
        };
        let name = format!(
            "device {}.png",
            time_of_day(story.wall_ms(t), true).replace(':', ".")
        );
        let chat = self.chat_id();
        let work = cx.background_spawn(async move {
            #[cfg(target_os = "macos")]
            let png = still.and_then(|still| png(&still)).map(|png| (png, name));
            #[cfg(not(target_os = "macos"))]
            let png = None.filter(|_: &(Vec<u8>, String)| name.is_empty());
            let lines = super::reader::lines(&journal, &story, t).unwrap_or_default();
            MomentNote {
                still: png,
                text: with_log(told, &lines, t, &story),
            }
        });
        cx.spawn(async move |this, cx| {
            let note = work.await;
            let _ = this.update(cx, |_, cx| cx.emit(DeviceEvent::Send(chat, Box::new(note))));
        })
        .detach();
    }

    /// What was done around `t`, for a model to read.
    pub(super) fn describe_moment(&self, story: &Story, t: u64) -> String {
        let timeline = &self.timeline;
        let mut out = format!(
            "A moment of this worktree's device, {}.\n",
            time_of_day(story.wall_ms(t), true)
        );
        match story.place(t) {
            Place::Picture { .. } => out += "The attached picture is its screen then.\n",
            Place::Gap(gap) => out += &format!("There is no picture. {}.\n", gap.why.says()),
            Place::Nothing => out += "There is no picture.\n",
        }
        let upto = story.moments.partition_point(|m| m.t <= t);
        let told = |m: &&Moment| m.what != What::Screen;
        let mut around: Vec<&Moment> = (story.moments[..upto].iter().rev())
            .filter(told)
            .take(SENT_MOMENTS * 2 / 3)
            .collect();
        around.reverse();
        around.extend(
            (story.moments[upto..].iter())
                .filter(told)
                .take(SENT_MOMENTS / 3),
        );
        if !around.is_empty() {
            out += "\nWhat happened around it, in seconds from it:\n";
        }
        for m in around {
            let away = m.t as f64 / SECOND as f64 - t as f64 / SECOND as f64;
            let by = match m.actor() {
                Some(Actor::Agent {
                    session,
                    turn: Some(turn),
                }) => format!(" (session {session}, turn {turn})"),
                Some(Actor::Agent { session, .. }) => format!(" (session {session})"),
                _ => String::new(),
            };
            let said: String = for_agent(m, &timeline.tell(m)).chars().take(500).collect();
            out += &format!("{away:+.1} {said}{by}\n");
        }
        out
    }
}

/// What the user is told of `moment`, for an agent: "you" is the user.
fn for_agent(moment: &Moment, said: &str) -> String {
    let of_user = matches!(moment.what, What::Note(_)) || moment.actor() == Some(&Actor::User);
    let yours = [("You ", "The user "), ("Your ", "The user's ")];
    (yours.iter().filter(|_| of_user))
        .find_map(|(you, user)| Some(format!("{user}{}", said.strip_prefix(you)?)))
        .unwrap_or_else(|| said.to_owned())
}

/// `told` with the lines of the log around `t`, within the size sent.
fn with_log(mut told: String, lines: &[LogRow], t: u64, story: &Story) -> String {
    let upto = lines.partition_point(|l| l.t <= t);
    let range = upto.saturating_sub(SENT_LINES.0)..(upto + SENT_LINES.1).min(lines.len());
    let line = |l: &LogRow| {
        let time = time_of_day(story.wall_ms(l.t), true);
        let level = if l.crash { "crash" } else { l.level.name() };
        format!("{time} {level} {}: {}\n", l.process, l.message)
    };
    let mut kept: Vec<String> = lines[range].iter().map(line).collect();
    // Errors may be long. What is furthest back goes first.
    let room = SENT_TEXT.saturating_sub(told.len());
    let mut size: usize = kept.iter().map(String::len).sum();
    while size > room && !kept.is_empty() {
        size -= kept.remove(0).len();
    }
    if !kept.is_empty() {
        told += "\nThe log around it:\n";
        told.extend(kept);
    }
    told.truncate(told.floor_char_boundary(SENT_TEXT));
    told
}

#[cfg(target_os = "macos")]
fn png(still: &chasm_device_capture::Past) -> Option<Vec<u8>> {
    let picture = image::RgbImage::from_raw(still.width, still.height, still.rgb()?)?;
    let mut png = std::io::Cursor::new(Vec::new());
    (picture.write_to(&mut png, image::ImageFormat::Png)).ok()?;
    Some(png.into_inner())
}
