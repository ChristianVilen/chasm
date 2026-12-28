//! Marking a stretch of the timeline to save it as a video.

use chasm_ui::tip::Beside as _;
use gpui::{
    Bounds, ClickEvent, Context, Div, Pixels, SharedString, Stateful, Window, div, fill, point,
    prelude::*, px, size,
};

use super::super::DevicePane;
use super::super::view::strip_row;
use super::band::Room;
use super::pane::{Timeline, local};
use super::plan::{Plan, Wishes, deeds, stretch_at};
use super::runs::Saving;
use super::story::SECOND;
use crate::chat::ui;
use crate::cleanup::{Tick, tick};
use crate::dev_control::maybe_target;
use crate::icons::Icon;
use crate::style::{self, Typed as _};

/// The shortest clip.
const LEAST: u64 = SECOND / 2;
/// How wide a handle is, and how far from its middle a press takes it.
const HANDLE: f32 = 7.;
const REACH: f32 = 9.;
/// A clip that has less of the track than this is brought nearer, for its
/// handles to have room.
const SMALL: f64 = 0.3;

/// An end of the clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    From,
    Until,
}

#[derive(Clone)]
pub(super) struct Clip {
    from: u64,
    until: u64,
    /// The end that was moved last, which the keys move.
    last: End,
    /// How far the pointer that has it is from its end.
    held: Option<Pixels>,
    wishes: Wishes,
    /// What the video will be made of. `None` if there would be nothing in it.
    plan: Option<Plan>,
    /// What the track showed before.
    window: Option<(f64, f64)>,
}

impl Clip {
    pub fn ends(&self) -> (u64, u64) {
        (self.from, self.until)
    }

    #[cfg(test)]
    pub fn plan(&self) -> Option<&Plan> {
        self.plan.as_ref()
    }

    /// Where one looks to see the picture at the end moved last. The clip is
    /// over before its second end.
    fn seen(&self) -> u64 {
        match self.last {
            End::From => self.from,
            End::Until => self.until.saturating_sub(1),
        }
    }
}

/// Paints what of `track` isn't in the clip darker, and the clip's handles
/// at its sides.
pub(super) fn paint(from: f32, until: f32, track: Bounds<Pixels>, window: &mut Window) {
    let part = |from: f32, until: f32, top: Pixels, height: Pixels| {
        Bounds::new(
            track.origin + point(px(from), top),
            size(px((until - from).max(0.)), height),
        )
    };
    let (wide, tall) = (f32::from(track.size.width), track.size.height);
    let veil = style::alpha(style::panel(), 0.65);
    window.paint_quad(fill(part(0., from.max(0.), px(0.), tall), veil));
    window.paint_quad(fill(part(until.min(wide), wide, px(0.), tall), veil));
    let (a, b) = (from.max(0.), until.min(wide));
    let line = px(2.);
    window.paint_quad(fill(part(a, b, px(0.), line), style::accent()));
    window.paint_quad(fill(part(a, b, tall - line, line), style::accent()));
    for left in [
        handle_left(from, End::From, wide),
        handle_left(until, End::Until, wide),
    ] {
        let Some(left) = left else { continue };
        let handle = part(left, left + HANDLE, px(0.), tall);
        window.paint_quad(fill(handle, style::accent()).corner_radii(px(2.)));
        let grip = size(px(1.), tall * 0.4);
        let at = handle.center() - point(grip.width / 2., grip.height / 2.);
        window.paint_quad(fill(Bounds::new(at, grip), style::on_accent()));
    }
}

/// The left side of a handle, which is beside the clip and not over it, but
/// always on the track. `None` if its end isn't on show.
fn handle_left(x: f32, end: End, wide: f32) -> Option<f32> {
    let left = match end {
        End::From => x - HANDLE,
        End::Until => x,
    };
    (-0.5..=wide + 0.5)
        .contains(&x)
        .then(|| left.clamp(0., (wide - HANDLE).max(0.)))
}

impl Timeline {
    /// Works out anew what the clip's video is made of.
    pub(super) fn plan_clip(&mut self) {
        if let Some(clip) = &mut self.clip {
            clip.plan = Plan::of(&self.story, clip.from, clip.until, clip.wishes);
        }
    }

    /// What plays: the clip, or else all.
    pub(super) fn plays_over(&self) -> (u64, u64) {
        let all = (self.story.start, self.story.end);
        self.clip.as_ref().map_or(all, Clip::ends)
    }

    /// Forgets the clip, which it returns, and shows what was on show before
    /// it.
    pub(super) fn leave_clip(&mut self) -> Option<Clip> {
        self.end_drag();
        let clip = self.clip.take();
        if let Some(clip) = &clip {
            self.window = clip.window;
        }
        clip
    }

    /// Marks `clip`, with room for its handles.
    fn mark(&mut self, clip: Clip) {
        let (left, right) = (self.axis.x(clip.from), self.axis.x(clip.until));
        self.clip = Some(clip);
        self.plan_clip();
        let (_, shown) = self.view();
        let long = right - left;
        if long < shown * SMALL {
            self.set_window(left - long * 0.4, long * 1.8);
        } else if self.window.is_some_and(|(a, b)| left < a || right > a + b) {
            self.set_window(left - long * 0.05, (long * 1.1).max(shown));
        }
    }

    /// Lets go of the track. Whether the pointer had it.
    pub(super) fn end_drag(&mut self) -> bool {
        if let Some(clip) = &mut self.clip {
            clip.held = None;
        }
        std::mem::take(&mut self.dragging)
    }

    /// Where the handles are on the track, as it was painted last.
    fn handle_places(&self) -> Vec<(End, f32)> {
        let (Some(clip), Some((laid, _))) = (&self.clip, self.laid_at(px(0.))) else {
            return Vec::new();
        };
        let wide = self.track.get().map_or(0., |t| t.size.width.into());
        [(End::From, clip.from), (End::Until, clip.until)]
            .into_iter()
            .filter_map(|(end, t)| Some((end, handle_left(laid.place(t), end, wide)?)))
            .collect()
    }

    /// What the pointer finds over the handles.
    pub(super) fn handles(&self) -> impl Iterator<Item = Stateful<Div>> {
        self.handle_places().into_iter().map(|(end, left)| {
            let id = match end {
                End::From => "device-clip-from",
                End::Until => "device-clip-until",
            };
            div()
                .id(id)
                .debug_selector(move || id.into())
                .absolute()
                .top_0()
                .left(px(left + HANDLE / 2. - REACH))
                .w(px(REACH * 2.))
                .h_full()
                .cursor_ew_resize()
                .children(maybe_target(|| id))
        })
    }

    /// Moves the handle moved last to `t`, no further than the other allows.
    fn move_handle(&mut self, t: u64) {
        let (start, end) = (self.story.start, self.story.end);
        let Some(clip) = &mut self.clip else { return };
        match clip.last {
            End::From => clip.from = t.min(clip.until.saturating_sub(LEAST)).max(start),
            End::Until => clip.until = t.max(clip.from + LEAST).min(end),
        }
        self.plan_clip();
    }
}

impl DevicePane {
    /// Marks a stretch to begin with: the agent's turn, or some seconds.
    pub(super) fn begin_clip(&mut self, cx: &mut Context<Self>) {
        let timeline = &mut self.timeline;
        let Some(at) = timeline.at.filter(|_| !timeline.story.is_empty()) else {
            return;
        };
        let (from, until) = stretch_at(&timeline.story, at);
        // With nothing done all of it is waiting, and there'd be no video left.
        let skip = deeds(&timeline.story).next().is_some();
        timeline.mark(Clip {
            from,
            until,
            last: End::From,
            held: None,
            wishes: Wishes { taps: true, skip },
            plan: None,
            window: timeline.window,
        });
        // The picture and the time are of the stretch.
        if !(from..=until).contains(&at) {
            self.look_at(from, cx);
        }
        cx.notify();
    }

    fn end_clip(&mut self, cx: &mut Context<Self>) {
        if self.timeline.leave_clip().is_some()
            && let Some(at) = self.timeline.at
        {
            self.look_at(at, cx);
        }
        cx.notify();
    }

    /// Takes the handle at `x`, if there is one.
    pub(super) fn take_handle(&mut self, x: Pixels, cx: &mut Context<Self>) -> bool {
        let Some(track) = self.timeline.track.get() else {
            return false;
        };
        let along = f32::from(x - track.left());
        let near = (self.timeline.handle_places().into_iter())
            .map(|(end, left)| (end, (left + HANDLE / 2. - along).abs()))
            .filter(|(_, away)| *away <= REACH)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let (Some((end, _)), Some(clip)) = (near, &mut self.timeline.clip) else {
            return false;
        };
        clip.last = end;
        let t = match end {
            End::From => clip.from,
            End::Until => clip.until,
        };
        let seen = clip.seen();
        let off = (self.timeline.laid_at(px(0.))).map_or(0., |(laid, _)| along - laid.place(t));
        if let Some(clip) = &mut self.timeline.clip {
            clip.held = Some(px(off));
        }
        // The picture follows the hand from here on.
        self.timeline.dragging = true;
        self.look_at(seen, cx);
        true
    }

    /// Moves the handle that the pointer has to `x`, if it has one.
    pub(super) fn drag_handle(&mut self, x: Pixels, cx: &mut Context<Self>) -> bool {
        let Some(off) = self.timeline.clip.as_ref().and_then(|clip| clip.held) else {
            return false;
        };
        self.timeline.hover = None;
        if let Some(t) = self.timeline.time_at(x - off) {
            self.put_handle(t, cx);
        }
        true
    }

    /// Moves a handle to `t` and shows the picture there.
    fn put_handle(&mut self, t: u64, cx: &mut Context<Self>) {
        self.timeline.move_handle(t);
        if let Some(seen) = self.timeline.clip.as_ref().map(Clip::seen) {
            self.look_at(seen, cx);
        }
    }

    /// What the keyboard does while a clip is marked. Whether it is a key of
    /// the clip's.
    pub(super) fn clip_key(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) -> bool {
        let Some(clip) = &self.timeline.clip else {
            return false;
        };
        let at = match clip.last {
            End::From => clip.from,
            End::Until => clip.until,
        };
        let story = &self.timeline.story;
        let to = match (key, shift) {
            ("escape", false) => {
                self.end_clip(cx);
                return true;
            }
            ("left" | "right", false) => story.step(at, key == "right"),
            ("left" | "right", true) => {
                let ahead = key == "right";
                let ends = if ahead { story.end } else { story.start };
                story.step_moment(at, ahead).map_or(ends, |m| m.t)
            }
            ("home", _) => story.start,
            ("end", _) => story.end,
            _ => return false,
        };
        self.stop_playing();
        self.put_handle(to, cx);
        true
    }

    fn save_clip(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = &self.timeline.clip else {
            return;
        };
        let Some(plan) = clip.plan.clone() else {
            return;
        };
        let began = local(self.timeline.story.wall_ms(clip.from)).format("%Y-%m-%d %H.%M.%S");
        let name = format!("{} clip {began}", self.recorded_model());
        let mut what = format!("Saving clip {}", clock(plan.long()));
        for (is_on, says) in [
            (clip.wishes.taps, ", taps shown"),
            (clip.wishes.skip, ", waiting skipped"),
        ] {
            what += if is_on { says } else { "" };
        }
        self.save_video(Some(plan), name, what.into(), "clip", cx);
        // It is on its way, whatever is marked or looked at from here on.
        let marked = self.timeline.leave_clip();
        if let Some(saving) = &mut self.timeline.saving {
            saving.marked = marked.zip(self.timeline.run.as_ref().map(|run| run.dir.clone()));
        }
        if let Some(at) = self.timeline.at {
            self.look_at(at, cx);
        }
    }

    /// Marks again what wasn't saved after all, unless the user has gone on
    /// to something else.
    pub(super) fn mark_again(&mut self, saving: Saving) {
        let timeline = &mut self.timeline;
        let here = timeline.run.as_ref().map(|run| &run.dir);
        if let Some((mut clip, dir)) = saving.marked
            && here == Some(&dir)
            && timeline.at.is_some()
            && timeline.clip.is_none()
        {
            clip.window = timeline.window;
            timeline.mark(clip);
        }
    }

    /// The video that is being saved, whatever the pane shows meanwhile.
    pub(in crate::shell::device) fn saving_row(&self, cx: &Context<Self>) -> Option<Div> {
        let saving = self.timeline.saving.as_ref()?;
        let (what, done) = (saving.what.clone(), saving.done.clamp(0., 1.));
        let narrow = self.timeline.room.get() <= Room::Narrow;
        let track = div()
            .flex_1()
            .min_w(px(40.))
            .h(px(3.))
            .rounded_full()
            .bg(style::well())
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .w(gpui::relative(done))
                    .bg(style::accent()),
            );
        Some(
            strip_row()
                .debug_selector(|| "device-saving".into())
                .text_color(style::muted())
                .child(
                    div()
                        .id("device-saving-what")
                        .min_w_0()
                        .map(|what| match narrow {
                            true => what.flex_1(),
                            false => what.truncate(),
                        })
                        .child(saving.what.clone())
                        .tooltip_beside(move |_, cx| crate::tooltip::text(what.clone(), cx)),
                )
                .child(
                    div()
                        .flex_none()
                        .child(format!("{}%", (done * 100.) as u32)),
                )
                // Where there is little room the words need it, on two lines.
                .children((!narrow).then_some(track))
                .child(
                    ui::small_button("device-saving-stop", "Stop", ui::Tone::Secondary, true)
                        .tooltip_beside(|_, cx| crate::tooltip::text("Stop saving", cx))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.stop_saving())),
                ),
        )
    }

    pub(super) fn clip_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let films = !self.timeline.story.films.is_empty();
        let can = films && cfg!(any(target_os = "macos", test));
        ui::icon_button("device-clip", Icon::Scissors, can)
            .tooltip_beside(|_, cx| crate::tooltip::text("Clip. Save a part as a video", cx))
            .when(can, |button| {
                button.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.stop_playing();
                    this.begin_clip(cx)
                }))
            })
    }

    /// How long the clip will be, what is drawn into it and left out of it,
    /// and what to do with it.
    pub(super) fn clip_rows(&self, cx: &Context<Self>) -> Option<Div> {
        let clip = self.timeline.clip.as_ref()?;
        let row = || div().flex().items_center().gap(style::space::S8);
        let long = match &clip.plan {
            Some(plan) => row()
                .gap(style::space::S4)
                .child("Clip")
                .child(div().text_color(style::text()).child(clock(plan.long()))),
            None => row().child("Nothing recorded"),
        };
        let long = long
            .debug_selector(|| "device-clip-long".into())
            .flex_none()
            .text_color(style::muted());
        let switches = row()
            .flex_none()
            .gap(style::space::S12)
            .child(self.switch(
                "device-clip-taps",
                "Show taps",
                "Draw in the taps, and say below the picture what was done",
                clip.wishes.taps,
                |wishes| &mut wishes.taps,
                cx,
            ))
            .child(self.switch(
                "device-clip-skip",
                "Skip waiting",
                "Leave out where nothing moves and nothing is done",
                clip.wishes.skip,
                |wishes| &mut wishes.skip,
                cx,
            ));
        let one_at_a_time = self.timeline.saving.is_some();
        let ends = row()
            .child(div().flex_1())
            .child(
                ui::small_button("device-clip-cancel", "Cancel", ui::Tone::Secondary, true)
                    .tooltip_beside(|_, cx| {
                        crate::tooltip::keyed("Leave the clip", Some("esc"), cx)
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.end_clip(cx))),
            )
            .child({
                let can = clip.plan.is_some() && !one_at_a_time;
                ui::small_button(
                    "device-clip-save",
                    "Save to Downloads",
                    ui::Tone::Primary,
                    can,
                )
                .when(one_at_a_time, |save| {
                    save.tooltip_beside(|_, cx| {
                        crate::tooltip::text("Once the video being saved is done", cx)
                    })
                })
                .when(can, |save| {
                    save.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_clip(cx)))
                })
            });
        let rows = div()
            .debug_selector(|| "device-clip-rows".into())
            .pt(style::space::S8)
            .pl(style::space::S6)
            .ty(style::ty::LABEL);
        Some(match self.timeline.room.get() >= Room::Whole {
            true => rows.child(
                row()
                    .gap(style::space::S12)
                    .child(long)
                    .child(switches)
                    .child(ends.flex_1()),
            ),
            false => rows
                .flex()
                .flex_col()
                .gap(style::space::S8)
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .child(long)
                        .child(switches),
                )
                .child(ends.w_full()),
        })
    }

    fn switch(
        &self,
        id: &'static str,
        label: &'static str,
        tip: &'static str,
        on: bool,
        which: fn(&mut Wishes) -> &mut bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let state = if on { Tick::On } else { Tick::Off };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .cursor_pointer()
            .text_color(style::text2())
            .whitespace_nowrap()
            .child(tick(state, false))
            .child(label)
            .children(maybe_target(|| id))
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(clip) = &mut this.timeline.clip {
                    let wish = which(&mut clip.wishes);
                    *wish = !*wish;
                    this.timeline.plan_clip();
                    cx.notify();
                }
            }))
    }
}

/// A length as players show it: "0:14".
fn clock(ns: u64) -> SharedString {
    let secs = (ns + SECOND / 2) / SECOND;
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs / 60 % 60, secs % 60),
    }
    .into()
}
