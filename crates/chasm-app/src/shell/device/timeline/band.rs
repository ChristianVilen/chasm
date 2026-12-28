//! The timeline under the screen, and what is said of the moment looked at.
//! Both are there only while the user looks back, as is the way back.

use std::sync::Arc;

use chasm_device_protocol::Actor;
use chasm_ui::tip::Beside as _;
use gpui::{
    Bounds, ClickEvent, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, Pixels, Rgba, ScrollDelta, ScrollEvent, SharedString, Stateful, Window, canvas,
    div, fill, point, prelude::*, px, size,
};

use super::super::DevicePane;
use super::super::lease::Card;
use super::super::phase::Phase;
use super::super::view::{fitted_words, strip_row};
use super::axis::Axis;
use super::pane::{Timeline, time_of_day};
use super::story::{Moment, Place, SECOND, Story, What, Why};
use crate::chat::ui;
use crate::dev_control::maybe_target;
use crate::icons::{Icon, icon};
use crate::prefix::Cmd;
use crate::style::{self, Pressable as _, Typed as _};

/// The least room, in design pixels, in which what led to a moment is said,
/// with its dot. In less, only a letter or two of it would be there.
const CAUSE: f32 = 100.;
/// How far a dot's halo reaches.
const HALO: Pixels = px(3.);
/// The track's height, in design pixels.
const TRACK: f32 = 26.;
/// How much room the pane has across, for what is left out where there is
/// little.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::shell::device) enum Room {
    /// A word more than who has control doesn't fit.
    Tight,
    /// Nor does the recording's word, beside who has control.
    #[default]
    Narrow,
    Wide,
    /// While an agent has control, the recording's word fits beside a long
    /// action, of some 220 design pixels.
    Wider,
    /// And how to take over.
    Ample,
    /// And who the agent is.
    Whole,
    /// Looking back, a usual sentence fits beside the time and the buttons,
    /// such as `"Medium" didn't appear on the screen after the agent waited for it` with its
    /// 300 design pixels.
    Full,
}

impl Room {
    /// The room of a pane that is `across` wide.
    pub fn of(across: Pixels, rem: Pixels) -> Self {
        let under = |least: f32| across < style::r(least).to_pixels(rem);
        match () {
            () if under(324.) => Room::Tight,
            () if under(406.) => Room::Narrow,
            () if under(420.) => Room::Wide,
            () if under(520.) => Room::Wider,
            () if under(590.) => Room::Ample,
            () if under(660.) => Room::Whole,
            () => Room::Full,
        }
    }
}

/// The longest that the mark of the recording says.
const NOT_RECORDING: &str = "Not recording";
/// How far a notch of a wheel moves the track.
const NOTCH: f32 = 40.;
/// How much a scroll by a pixel zooms.
const ZOOM: f64 = 0.004;

/// What a column of the track marks. The later ones cover those before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Tick {
    #[default]
    None,
    Screen,
    Note,
    User,
    Agent,
    /// What an agent did that failed.
    Failed,
    Error,
    Crash,
}

impl Tick {
    fn of(moment: &Moment) -> Self {
        match (&moment.what, moment.actor()) {
            _ if moment.failed() => Tick::Failed,
            (_, Some(Actor::User)) => Tick::User,
            (_, Some(Actor::Agent { .. })) => Tick::Agent,
            (What::Error { .. }, _) => Tick::Error,
            (What::Crash { .. }, _) => Tick::Crash,
            (What::Screen, _) => Tick::Screen,
            _ => Tick::Note,
        }
    }

    /// Its colour, and how much of the track's height it takes.
    fn look(self) -> (Rgba, f32) {
        match self {
            Tick::None => (style::faint(), 0.),
            Tick::Screen => (style::alpha(style::text(), 0.22), 0.3),
            Tick::Note => (style::muted(), 0.45),
            Tick::User => (style::run(), 0.7),
            Tick::Agent => (style::accent(), 0.7),
            Tick::Failed => (style::fail(), 0.7),
            Tick::Error => (style::fail(), 0.85),
            Tick::Crash => (style::fail(), 1.),
        }
    }
}

/// What the track shows, worked out once for a story, a zoom and a width.
pub(super) struct Columns {
    story: Arc<Story>,
    axis: Arc<Axis>,
    view: (f64, f64),
    width: Pixels,
    /// From where to where, in pixels.
    films: Vec<(f32, f32)>,
    gaps: Vec<(f32, f32, Why)>,
    /// The breaks for when nothing happened, and what is said of them.
    quiet: Vec<(f32, f32, SharedString)>,
    /// A mark for each two pixels.
    ticks: Vec<Tick>,
}

/// The pixels that a dot in a break is across.
const DOT: f32 = 2.;
/// The pixels a mark is wide.
const COLUMN: f32 = 2.;

impl Columns {
    fn of(story: &Arc<Story>, axis: &Arc<Axis>, view: (f64, f64), width: Pixels) -> Self {
        let wide = f32::from(width);
        let laid = axis.lay(view, wide);
        let at = |t: u64| laid.place(t);
        let breaks: Vec<(f32, f32)> = laid.breaks().map(|(a, b, _)| (a, b)).collect();
        // The column at `x`, or the one beside the break it would run into.
        let column = |x: f32| {
            let column = (x / COLUMN).floor();
            let (left, right) = (column * COLUMN, (column + 1.) * COLUMN);
            match breaks.iter().find(|(a, b)| right > *a && left < *b) {
                Some((a, _)) if x <= *a => (a / COLUMN).floor() - 1.,
                Some((_, b)) => (b / COLUMN).ceil(),
                None => column,
            }
        };
        let seen = |(from, to): (f32, f32)| {
            (to >= 0. && from <= wide).then_some((from.max(0.), to.min(wide)))
        };
        let mut ticks = vec![Tick::None; (wide / COLUMN).ceil().max(1.) as usize];
        for moment in &story.moments {
            // The clock's.
            if axis.quiet_at(moment.t).is_some() {
                continue;
            }
            let x = at(moment.t);
            // The last of all would be cut in half at the very end.
            let column = column(x.min(wide - COLUMN));
            if column >= 0.
                && x <= wide
                && let Some(tick) = ticks.get_mut(column as usize)
            {
                *tick = (*tick).max(Tick::of(moment));
            }
        }
        Self {
            films: (story.films.iter())
                .filter_map(|f| seen((at(f.t0), at(f.end))))
                .collect(),
            gaps: (story.gaps.iter())
                .filter_map(|g| {
                    // However short, that something is left out can be seen.
                    let (from, to) = (at(g.from), at(g.to));
                    let (from, to) = seen((from, to.max(from + 3.)))?;
                    Some((from, to, g.why.clone()))
                })
                .collect(),
            quiet: (laid.breaks())
                .filter_map(|(from, to, quiet)| {
                    let (from, to) = seen((from, to))?;
                    Some((from, to, quiet_says(quiet.long())))
                })
                .collect(),
            ticks,
            story: story.clone(),
            axis: axis.clone(),
            view,
            width,
        }
    }

    /// The stretches that look unlike the rest, from where to where, and
    /// why they do.
    fn explained(&self) -> Vec<(f32, f32, SharedString)> {
        let gaps = self.gaps.iter().map(|(a, b, why)| (*a, *b, why.says()));
        self.quiet.iter().cloned().chain(gaps).collect()
    }

    fn is_of(&self, story: &Arc<Story>, axis: &Arc<Axis>, view: (f64, f64), width: Pixels) -> bool {
        Arc::ptr_eq(&self.story, story)
            && Arc::ptr_eq(&self.axis, axis)
            && self.view == view
            && self.width == width
    }

    fn paint(&self, track: Bounds<Pixels>, window: &mut Window) {
        let part = |from: f32, to: f32| {
            Bounds::new(
                track.origin + point(px(from), px(0.)),
                size(px((to - from).max(1.)), track.size.height),
            )
        };
        for (from, to) in &self.films {
            let color = style::mix(style::text(), 0.13, style::well());
            window.paint_quad(fill(part(*from, *to), color));
        }
        // Where nothing happened the track is cut in two, with the dots of
        // something left out.
        for (from, to, _) in &self.quiet {
            let cut = part(*from, *to);
            window.paint_quad(fill(cut, style::panel()));
            let step = DOT * 2.;
            if cut.size.width < px(step * 3.) {
                continue;
            }
            let across = point(px(step), px(0.));
            let first = cut.center() - across - point(px(DOT / 2.), px(DOT / 2.));
            for n in 0..3 {
                let at = Bounds::new(first + across * n as f32, size(px(DOT), px(DOT)));
                window.paint_quad(fill(at, style::muted()).corner_radii(px(DOT / 2.)));
            }
        }
        for (from, to, why) in &self.gaps {
            let at = part(*from, *to);
            let (ground, ink) = match why.is_kept_out() {
                true => (style::wait(), 0.5),
                false => (style::text(), 0.16),
            };
            window.paint_quad(fill(at, style::well()));
            window.paint_quad(fill(
                at,
                gpui::pattern_slash(style::alpha(ground, ink), 1.5, 5.),
            ));
        }
        for (n, tick) in self.ticks.iter().enumerate() {
            let (color, tall) = tick.look();
            if tall == 0. {
                continue;
            }
            let height = track.size.height * tall;
            let left = track.left() + px(n as f32 * COLUMN);
            let at = Bounds::new(
                point(left, track.bottom() - height),
                size(px(COLUMN), height),
            );
            window.paint_quad(fill(at, color));
        }
    }
}

/// What is said of a stretch of `long` in which nothing happened.
fn quiet_says(long: u64) -> SharedString {
    let secs = (long as f64 / SECOND as f64).round() as u64;
    let long = match (secs, (secs + 30) / 60) {
        (..60, _) => format!("{secs} s"),
        (_, minutes @ ..60) => format!("{minutes} min"),
        (_, minutes) if minutes % 60 == 0 => format!("{} h", minutes / 60),
        (_, minutes) => format!("{} h {} min", minutes / 60, minutes % 60),
    };
    format!("Nothing happened for {long}").into()
}

/// How long before `t` something was, if that is worth saying.
fn before(t: u64, moment: u64) -> Option<String> {
    let away = t.saturating_sub(moment);
    match away / SECOND {
        0 => None,
        1..10 => Some(format!("{:.1}s before", away as f64 / SECOND as f64)),
        secs => Some(format!("{} before", crate::fmt::duration(secs as i64))),
    }
}

/// What is said of a time.
struct Said {
    time: Option<SharedString>,
    says: SharedString,
    /// The same in ever fewer words, for where there is no room for it.
    shorter: Vec<String>,
    color: Rgba,
}

impl Timeline {
    /// What was at `t`.
    fn say(&self, t: u64) -> Said {
        let clock = |t: u64| Some(time_of_day(self.story.wall_ms(t), true).into());
        // One thing for all of it, and since when.
        if let Some(quiet) = self.axis.quiet_at(t) {
            return Said {
                time: clock(quiet.since),
                says: quiet_says(quiet.long()),
                shorter: Vec::new(),
                color: style::muted(),
            };
        }
        let time = clock(t);
        let gap = match self.story.place(t) {
            Place::Gap(gap) => Some(gap.why.says()),
            _ => None,
        };
        let latest = self.story.latest(t);
        // What went on just then says more than that there is no picture.
        if let Some(gap) = gap
            && latest.is_none_or(|m| t - m.t > SECOND / 2)
        {
            return Said {
                time,
                says: gap,
                shorter: Vec::new(),
                color: style::muted(),
            };
        }
        let Some(moment) = latest else {
            return Said {
                time,
                says: SharedString::default(),
                shorter: Vec::new(),
                color: style::muted(),
            };
        };
        let tellings = self.tellings(moment);
        let before = before(t, moment.t);
        // How long before goes first.
        let mut all = tellings.into_iter().flat_map(|says| {
            let timed = (before.as_ref()).map(|before| format!("{says} · {before}"));
            timed.into_iter().chain([says])
        });
        Said {
            time,
            says: all.next().unwrap_or_default().into(),
            shorter: all.collect(),
            color: match moment.is_trouble() || moment.failed() {
                true => style::fail(),
                false => style::text2(),
            },
        }
    }

    /// What there is to say while nothing in particular is looked at.
    fn say_live(&self) -> Said {
        let quiet = |says: SharedString| Said {
            time: None,
            says,
            shorter: Vec::new(),
            color: style::muted(),
        };
        if let Some((done, _)) = &self.exporting {
            let done = (done * 100.) as u32;
            return quiet(format!("Saving the video, {done}%").into());
        }
        if let Some(why) = &self.failed {
            return quiet(why.clone());
        }
        match self.story.latest(self.story.end) {
            Some(moment) => Said {
                time: None,
                says: self.tell(moment),
                shorter: self.tellings(moment).split_off(1),
                color: match moment.is_trouble() || moment.failed() {
                    true => style::fail(),
                    false => style::muted(),
                },
            },
            None if self.run.is_none() => {
                let ours = self.kept.iter().filter(|kept| self.is_ours(kept));
                quiet(match ours.count() {
                    0 => SharedString::default(),
                    1 => "1 recording kept".into(),
                    n => format!("{n} recordings kept").into(),
                })
            }
            None if self.run.as_ref().is_some_and(|run| run.past) => {
                quiet("Reading the recording".into())
            }
            None => quiet(SharedString::default()),
        }
    }
}

impl DevicePane {
    /// Opens the timeline, and goes back to the device. While nothing is
    /// recorded it does nothing.
    pub(in crate::shell::device) fn look_back_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let past = self.has_past();
        let on = self.timeline.is_open();
        // An id each, so neither shows the other's tooltip.
        let id = match on {
            true => "device-look-back-stop",
            false => "device-look-back",
        };
        ui::icon_button(id, Icon::Clock, past)
            .when(on, |button| button.bg(style::sel()))
            .tooltip_beside(move |_, cx| {
                let label = match on {
                    true => "Stop looking back",
                    false => "Look back. Replay what happened on the device",
                };
                crate::tooltip::command(label, Cmd::LookBackDevice, cx)
            })
            .when(past, |button| {
                button.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.toggle_looking_back(cx)
                }))
            })
    }

    /// The timeline, while it is open.
    pub(in crate::shell::device) fn band(&self, cx: &Context<Self>) -> Option<Div> {
        self.timeline.is_open().then(|| {
            div()
                .debug_selector(|| "device-timeline".into())
                .flex_none()
                .px(style::space::S8)
                .pb(style::space::S8)
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(style::border())
                .bg(style::panel())
                .ty(style::ty::LABEL)
                .child(self.band_head(cx))
                .child(self.track(cx))
                .children(self.scale())
                .children(self.clip_rows(cx))
        })
    }

    /// When the track begins and ends, for what it is to be seen.
    fn scale(&self) -> Option<Div> {
        let timeline = &self.timeline;
        let story = &timeline.story;
        let live = timeline.run.as_ref().is_some_and(|run| run.live);
        let (from, len) = timeline.view();
        let (from, to) = (timeline.axis.t(from), timeline.axis.t(from + len));
        let end = match live && to >= story.end {
            true => "now".to_owned(),
            false => time_of_day(story.wall_ms(to), false),
        };
        (!story.is_empty()).then(|| {
            div()
                .pt(style::space::S4)
                .flex()
                .justify_between()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(time_of_day(story.wall_ms(from), false))
                .child(end)
        })
    }

    fn band_head(&self, cx: &Context<Self>) -> Div {
        let timeline = &self.timeline;
        let back = self.looking_back();
        let Said {
            time,
            says,
            shorter,
            color,
        } = match timeline.hover.or(timeline.at) {
            // The clip's own rows tell of what is being saved.
            Some(t) if timeline.exporting.is_none() || timeline.clip.is_some() => timeline.say(t),
            _ => timeline.say_live(),
        };
        let full = says.clone();
        // Nobody can read tenths that run. Their place is kept, for what is
        // said beside them to stay.
        let runs = timeline.is_playing() && timeline.hover.is_none();
        let time = time.map(|time| {
            let (secs, tenths) = time.split_at(time.rfind('.').unwrap_or(time.len()));
            let tenths = div().child(SharedString::from(tenths.to_owned()));
            div()
                .flex_none()
                .flex()
                .text_color(style::text())
                .child(SharedString::from(secs.to_owned()))
                .child(match runs {
                    true => tenths.invisible(),
                    false => tenths.debug_selector(|| "device-tenths".into()),
                })
        });
        let key = |id, glyph, label: &'static str, key: &'static str| {
            ui::icon_button(id, glyph, true)
                .tooltip_beside(move |_, cx| crate::tooltip::keyed(label, Some(key), cx))
        };
        let row = || div().flex().items_center().gap(style::space::S6);
        let said = row().flex_1().min_w_0().children(time).child(
            div()
                .id("device-moment")
                .debug_selector(|| "device-moment".into())
                .flex_1()
                .min_w_0()
                .h(style::ty::LABEL.line)
                .when(!full.is_empty(), |d| {
                    d.tooltip_beside(move |_, cx| crate::tooltip::text(full.clone(), cx))
                })
                .child(fitted_words(says, shorter, color)),
        );
        let keys = back.then(|| {
            let playing = timeline.is_playing();
            div()
                .flex_none()
                .flex()
                .child(
                    key("device-before", Icon::ChevronLeft, "Moment before", "⇧←").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.step_moment(false, cx)),
                    ),
                )
                .child(
                    match playing {
                        true => key("device-play", Icon::Pause, "Stop", "space"),
                        false => key("device-play", Icon::Play, "Play", "space"),
                    }
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.play(cx))),
                )
                .child(
                    key("device-after", Icon::ChevronRight, "Moment after", "⇧→").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.step_moment(true, cx)),
                    ),
                )
                .child(self.clip_button(cx))
        });
        let log_says = match timeline.logs_open {
            true => "Hide the log",
            false => "Show the log",
        };
        let log = ui::icon_button("device-log", Icon::Doc, true)
            .when(timeline.logs_open, |b| b.bg(style::sel()))
            .tooltip_beside(move |_, cx| crate::tooltip::text(log_says, cx))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_logs(cx)));
        let mark = back.then(|| self.recording_mark(true, cx)).flatten();
        let live = back.then(|| {
            let (label, tip) = self.way_out();
            ui::small_button("device-live", label, ui::Tone::Primary, true)
                .tooltip_beside(move |_, cx| crate::tooltip::keyed(tip, Some("esc"), cx))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.go_live(cx)
                }))
        });
        if timeline.clip.is_some() {
            // Its rows are below the track, and the keys go by the handles.
            return row()
                .pt(style::space::S4)
                .h(style::r(28.))
                .pl(style::space::S6)
                .child(said)
                .children(mark);
        }
        let runs = self.runs_button(cx);
        // Not by how long this moment's words are, or the rows would jump from
        // one to the next.
        if timeline.room.get() < Room::Full {
            return div()
                .pt(style::space::S4)
                .child(
                    row()
                        .h(style::r(24.))
                        .pl(style::space::S6)
                        .child(said)
                        .children(mark),
                )
                .child(
                    row()
                        .h(style::r(30.))
                        .child(runs)
                        .children(keys)
                        .child(div().flex_1())
                        .child(log)
                        .children(live),
                );
        }
        row()
            .h(style::r(32.))
            .child(runs)
            .child(said)
            .children(keys)
            .child(log)
            .children(mark)
            .children(live)
    }

    /// What the button that ends looking back says, and its tooltip.
    pub(super) fn way_out(&self) -> (&'static str, &'static str) {
        match self.lease.card().is_none_or(Card::moves) {
            // All of it has no room beside the other buttons.
            true if self.timeline.room.get() == Room::Tight => ("Live", "Back to the device now"),
            true => ("Back to live", "Back to the device now"),
            false => ("Done", "Stop looking back"),
        }
    }

    /// The mark of the recording in a place that is as wide whatever it says,
    /// so that what is beside it stays where it is.
    pub(in crate::shell::device) fn recording_place(&self, brief: bool, cx: &Context<Self>) -> Div {
        let widest = div()
            .invisible()
            .h_0()
            .overflow_hidden()
            .px(style::space::S6)
            .flex()
            .gap(style::space::S6)
            .child(div().flex_none().size(style::icon::I12))
            .children((!brief).then_some(NOT_RECORDING));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .items_end()
            .children(self.recording_mark(brief, cx))
            .child(widest)
    }

    /// Whether it says that nothing is recorded, by the user's wish or not.
    /// The dot alone wouldn't tell.
    pub(in crate::shell::device) fn tells_of_a_halt(&self) -> bool {
        (self.state.as_ref()).is_some_and(|state| {
            state.paused || !state.recording && self.way.tells_of_no_recording()
        })
    }

    /// Whether the device is being recorded, which a click changes. A `brief`
    /// one is without its word.
    pub(in crate::shell::device) fn recording_mark(
        &self,
        brief: bool,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let coming = matches!(self.phase(), Phase::Coming(_)) && !self.is_calm(&self.phase());
        let state = (self.state.as_ref()).filter(|_| self.link.is_some() && !coming)?;
        if !state.recording && !state.paused && !self.way.tells_of_no_recording() {
            return None;
        }
        let blocked = self.pause_blocked();
        let (color, says, tells) = if state.paused {
            (
                style::wait(),
                "Paused",
                "Recording is paused. Click to go on, so you can look back",
            )
        } else if state.recording {
            (
                style::fail(),
                "Recording",
                "Recorded so you can look back. Stays on this Mac. Click to pause",
            )
        } else {
            // A password is being typed, or the video can't be written.
            (style::faint(), NOT_RECORDING, "")
        };
        let tip: SharedString = match blocked {
            Some(why) => format!("{says}. {why}.").into(),
            None if state.paused || state.recording => tells.into(),
            None => {
                let story = &self.timeline.story;
                let gap = story.gaps.last().filter(|g| g.to >= story.end);
                gap.map_or("Not recording just now".into(), |g| g.why.says())
            }
        };
        Some(
            div()
                .id("device-recording")
                .group("device-recording")
                .debug_selector(|| "device-recording".into())
                .relative()
                .flex_none()
                .h(style::height::H22)
                .px(style::space::S6)
                .flex()
                .items_center()
                .gap(style::space::S6)
                .rounded(style::radius::R5)
                .child({
                    // Under the pointer it is what a click does.
                    let acts = blocked.is_none();
                    let dot = div().size(style::space::S8).rounded_full();
                    let dot = match state.recording || state.paused {
                        true => dot.bg(color),
                        false => dot.border_1().border_color(color),
                    };
                    let glyph = if state.paused {
                        Icon::Play
                    } else {
                        Icon::Pause
                    };
                    div()
                        .relative()
                        .flex_none()
                        .size(style::icon::I12)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(dot.when(acts, |dot| {
                            dot.group_hover("device-recording", |dot| dot.invisible())
                        }))
                        .children(acts.then(|| {
                            div()
                                .absolute()
                                .inset_0()
                                .invisible()
                                .group_hover("device-recording", |glyph| glyph.visible())
                                .child(icon(glyph, style::icon::I12).text_color(style::text()))
                        }))
                })
                .when(!brief, |mark| {
                    mark.child(div().text_color(style::text2()).child(says))
                })
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                .children(maybe_target(|| "device-recording"))
                .when(blocked.is_none(), |mark| {
                    mark.cursor_pointer()
                        .tinted()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_pause(cx)))
                }),
        )
    }

    fn track(&self, cx: &Context<Self>) -> Stateful<Div> {
        let timeline = &self.timeline;
        let (story, view) = (timeline.story.clone(), timeline.view());
        let (at, hover) = (timeline.at, timeline.hover);
        let axis = timeline.axis.clone();
        let (laid_out, columns) = (timeline.track.clone(), timeline.columns.clone());
        let pane = cx.weak_entity();
        let clip = timeline.clip.as_ref().map(|clip| clip.ends());
        // Where they were last painted. The pointer's coming paints anew.
        let explained = columns.borrow().as_ref().map(Columns::explained);
        let explained =
            (explained.into_iter().flatten().enumerate()).map(|(n, (from, to, why))| {
                div()
                    .id(("device-stretch", n))
                    .debug_selector(move || format!("device-stretch-{n}"))
                    .absolute()
                    .top_0()
                    .left(px(from))
                    .w(px(to - from))
                    .h_full()
                    .tooltip_beside(move |_, cx| crate::tooltip::text(why.clone(), cx))
            });
        let painted = canvas(
            move |bounds, _, _| laid_out.set(Some(bounds)),
            move |track, _, window, _| {
                follow_drag(&pane, window);
                let width = track.size.width;
                if width < px(1.) || story.is_empty() {
                    return;
                }
                let mut columns = columns.borrow_mut();
                let columns = match columns.take() {
                    Some(same) if same.is_of(&story, &axis, view, width) => columns.insert(same),
                    _ => columns.insert(Columns::of(&story, &axis, view, width)),
                };
                window.with_content_mask(Some(gpui::ContentMask { bounds: track }), |window| {
                    columns.paint(track, window);
                    let laid = axis.lay(view, width.into());
                    let mut line = |t: u64, color: Rgba, wide: Pixels| {
                        let x = (track.left() + px(laid.place(t)))
                            .min(track.right() - wide)
                            .max(track.left());
                        let at = Bounds::new(point(x, track.top()), size(wide, track.size.height));
                        window.paint_quad(fill(at, color));
                    };
                    if let Some(t) = hover.filter(|_| at != hover) {
                        line(t, style::alpha(style::text(), 0.4), px(1.));
                    }
                    if let Some(t) = at {
                        line(t, style::text(), px(2.));
                    }
                    if let Some((from, until)) = clip {
                        let [from, until] = [from, until].map(|t| laid.place(t));
                        super::clip::paint(from, until, track, window);
                    }
                });
            },
        )
        .size_full();
        div()
            .id("device-track")
            .debug_selector(|| "device-track".into())
            .relative()
            .w_full()
            .h(style::r(TRACK))
            .rounded(style::radius::R4)
            .overflow_hidden()
            .bg(style::well())
            .cursor_pointer()
            .child(painted)
            .children(explained)
            .children(timeline.handles())
            .children(maybe_target(|| "device-track"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if event.first_mouse {
                        return;
                    }
                    window.focus(&this.focus, cx);
                    this.press_track(event.position.x, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.timeline.dragging {
                    this.hover_track(Some(event.position.x), cx)
                }
            }))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !*over && !this.timeline.dragging {
                    this.hover_track(None, cx)
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let by = match event.delta {
                    ScrollDelta::Pixels(d) => d,
                    ScrollDelta::Lines(d) => point(px(d.x * NOTCH), px(d.y * NOTCH)),
                };
                if by.x.abs() > by.y.abs() {
                    this.pan_track(by.x, cx)
                } else if by.y != px(0.) {
                    let factor = (f64::from(by.y) * ZOOM).exp();
                    this.zoom_track(factor, event.position.x, cx)
                }
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                cx.stop_propagation();
                this.zoom_track(f64::from(1. + event.delta).max(0.1), event.position.x, cx)
            }))
    }

    /// Why there is no picture of the time looked at, and whether it was
    /// left out on purpose.
    pub(super) fn gap_says(&self) -> Option<(SharedString, bool)> {
        let timeline = &self.timeline;
        let Some(at) = timeline.at else {
            return Some((timeline.failed.clone()?, false));
        };
        Some(match timeline.story.place(at) {
            Place::Picture { .. } => (timeline.playback.failed.clone()?, false),
            Place::Gap(gap) => {
                let kept_out = gap.why.is_kept_out();
                (gap.why.says(), kept_out)
            }
            Place::Nothing => ("There is no picture of this".into(), false),
        })
    }

    /// What is said over the screen where there is no picture of it.
    pub(in crate::shell::device) fn gap_card(&self) -> Option<Div> {
        let (says, kept_out) = self.gap_says()?;
        Some(
            div()
                .debug_selector(|| "device-gap".into())
                .max_w(px(220.))
                .px(style::space::S14)
                .py(style::space::S12)
                .flex()
                .flex_col()
                .items_center()
                .gap(style::space::S6)
                .rounded(style::radius::R8)
                .border_1()
                .border_color(style::edge())
                .bg(style::panel2())
                .text_center()
                .ty(style::ty::UI)
                .text_color(style::text())
                .child(
                    icon(
                        if kept_out { Icon::Lock } else { Icon::Info },
                        style::icon::I14,
                    )
                    .text_color(style::muted()),
                )
                .child(says),
        )
    }

    /// In place of who has control: what the moment looked at leads to, and
    /// what was done last before it unless that is the moment itself.
    pub(in crate::shell::device) fn past_strip(&self, cx: &Context<Self>) -> Div {
        let timeline = &self.timeline;
        let strip = strip_row().debug_selector(|| "device-strip".into());
        // Not before the recording is read.
        let Some(t) = timeline.at else {
            return strip;
        };
        let story = &timeline.story;
        let trouble = story.latest(t).filter(|m| m.is_trouble());
        let cause = story.cause(trouble.map_or(t, |m| m.t));
        let agent = story.agent_before(t).is_some();
        let color = match cause.and_then(|m| m.actor()) {
            Some(Actor::User) => style::run(),
            Some(Actor::Agent { .. }) => style::accent(),
            None => style::faint(),
        };
        let mut tellings = match cause {
            Some(cause) => timeline.tellings(cause),
            None => vec!["Nobody had done anything yet".to_owned()],
        };
        if cause.is_some() && trouble.is_some() {
            for says in &mut tellings {
                *says = format!("Before it: {says}");
            }
        }
        let shorter = tellings.split_off(1);
        let says: SharedString = tellings.remove(0).into();
        let told = cause.is_some() && story.latest(t).map(|m| m.t) == cause.map(|m| m.t);
        let to = cause.map(|m| m.t);
        let tip: SharedString = match to {
            Some(_) => format!("{says}. Click to go to it").into(),
            None => says.clone(),
        };
        strip
            .when(told, |strip| strip.child(div().flex_1()))
            .children((!told).then(|| {
                let cause = div()
                    .id("device-cause")
                    .debug_selector(|| "device-cause".into())
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(style::ty::LABEL.line)
                    .child(fitted_words(
                        says,
                        shorter,
                        match cause.is_some_and(Moment::failed) {
                            true => style::fail(),
                            false => style::text(),
                        },
                    ))
                    .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                    .children(maybe_target(|| "device-cause"))
                    .when_some(to, |cause, to| {
                        cause.cursor_pointer().on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| this.look_at(to, cx)),
                        )
                    });
                // One line of a wrapping row: what has less room than `CAUSE`
                // wraps out of sight, below the empty first part.
                div()
                    .flex_1()
                    .min_w_0()
                    .h(style::ty::LABEL.line)
                    // Room for the dot's halo.
                    .ml(-HALO)
                    .pl(HALO)
                    .overflow_hidden()
                    .flex()
                    .flex_wrap()
                    .child(div().h_full())
                    .child(
                        div()
                            .flex_grow(1.)
                            .flex_basis(style::r(CAUSE))
                            .min_w_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(style::space::S8)
                            .child(ui::halo_dot(color))
                            .child(cause),
                    )
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .gap(style::space::S6)
                    .child(
                        ui::small_button(
                            "device-send-moment",
                            // Its tooltip says where, too.
                            match timeline.room.get() {
                                Room::Tight => "Add",
                                _ => "Add to message",
                            },
                            ui::Tone::Secondary,
                            true,
                        )
                        .tooltip_beside(|_, cx| {
                            crate::tooltip::text(
                                "Add this moment to your message: the picture, \
                                     what was done around it and the log",
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_moment(cx))),
                    )
                    .when(agent, |row| {
                        row.child(
                            ui::small_button(
                                "device-to-turn",
                                "Show turn",
                                ui::Tone::Secondary,
                                true,
                            )
                            .tooltip_beside(|_, cx| {
                                crate::tooltip::text("Show the agent's turn in its chat", cx)
                            })
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.show_cause(false, cx)
                                }),
                            ),
                        )
                        .child(
                            ui::small_button(
                                "device-to-files",
                                "Changes",
                                ui::Tone::Secondary,
                                true,
                            )
                            .tooltip_beside(|_, cx| {
                                crate::tooltip::text("Show what the turn changed in the code", cx)
                            })
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.show_cause(true, cx)
                                }),
                            ),
                        )
                    }),
            )
    }
}

/// A drag on the track goes on wherever the pointer goes.
fn follow_drag(pane: &gpui::WeakEntity<DevicePane>, window: &mut Window) {
    let moved = pane.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == gpui::DispatchPhase::Capture {
            let _ = moved.update(cx, |this, cx| {
                if this.timeline.dragging {
                    this.drag_track(event.position.x, cx)
                }
            });
        }
    });
    let released = pane.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == gpui::DispatchPhase::Capture && event.button == MouseButton::Left {
            let _ = released.update(cx, |this, cx| {
                if this.timeline.end_drag() {
                    this.timeline.hover = None;
                    cx.notify();
                }
            });
        }
    });
}
