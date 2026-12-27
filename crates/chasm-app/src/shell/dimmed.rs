//! What the window shows from its first frame until chasmd's rows and
//! workspace are in: the [afterimage](crate::afterimage) of the last run,
//! dimmed, and in the main area, once the wait is long, the logo and what is
//! waited for. [`super::launch`] has what went wrong instead.
//!
//! All of it is drawing. The shell's own model stays empty, `loaded` and
//! `workspace_loaded` stay false and the hub isn't told, so what acts, saves
//! or asks what is gone sees a launch as it is. What is dimmed is covered
//! from the pointer, and [`Shell::launch_holds`] refuses what a row would
//! ask for all the same.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use chasm_client::{View, WorkspaceView};
use chasm_protocol::{Row, WorktreeRef};
use gpui::{AnyElement, App, Context, Stateful, Task, Window, div, prelude::*, px};

use super::{Shell, launch_logo};
use crate::afterimage::{self, Stored};
use crate::sidebar::folds::Folds;
use crate::sidebar::{self, SidebarModel};
use crate::style::Typed as _;
use crate::workspace::{self, Selection};
use crate::{style, tabs, titlebar};

/// The opacity of an afterimage.
const DIMMED: f32 = 0.5;
/// How long the afterimage takes to brighten.
pub(super) const BRIGHTEN: Duration = Duration::from_millis(200);
/// How long the content takes to fade in.
const REVEAL: Duration = Duration::from_millis(160);
/// After the logo it has less left to do.
const REVEAL_AFTER_LOGO: Duration = Duration::from_millis(120);

/// Content that comes this soon after the first frame shows at once: there
/// was no wait to come out of, and a fade would only hold it back.
const QUICK: Duration = Duration::from_millis(120);

/// How long a launch goes before the logo shows, without and with an
/// afterimage to look at meanwhile, and how much longer before words do.
const LOGO_DELAY: Duration = Duration::from_millis(600);
const LOGO_DELAY_DIMMED: Duration = Duration::from_millis(1000);
const WORDS_DELAY: Duration = Duration::from_millis(600);
/// How long the words take to fade in.
const WORDS_IN: Duration = Duration::from_millis(240);

/// How long the live workspace waits, at most, for the chat in it to load
/// before it shows: mostly a frame or two, in which a chat would say that it
/// is read-only and then move as its parts come in.
const CHAT_WAIT: Duration = Duration::from_millis(150);

/// How long the live workspace waits, at most, for projects' worktrees to be
/// read before the live rows replace the afterimage's. Until they are read
/// the rows go by their directories' names, in another order.
const UNREAD_WAIT: Duration = Duration::from_millis(800);

/// How long after a change the afterimage is written, with what else
/// changed by then.
const SETTLE: Duration = Duration::from_secs(5);

/// The last run's sidebar and tabs.
pub(super) struct Ghost {
    pub view: WorkspaceView,
    pub model: Rc<SidebarModel>,
    pub folds: Folds,
    pub worktree: Option<WorktreeRef>,
    pub selected: Option<Selection>,
    pub attention: bool,
}

pub(super) struct Dimmed {
    /// Until the live rows take over.
    ghost: Option<Ghost>,
    /// There was one, so what shows live was dimmed and not absent.
    was: bool,
    opened: Instant,
    /// When the first frame was drawn.
    drawn: Option<Instant>,
    /// When the live workspace took over.
    live: Option<Instant>,
    /// When the main area began to show it.
    revealed: Option<Instant>,
    /// When the live rows took over, no sooner than the workspace.
    rows_live: Option<Instant>,
    /// Counts the frames drawn of the launch: the pane, which is cached,
    /// draws again for each.
    frame: u64,
    /// Nothing of the launch shows any more.
    over: bool,
    /// Draws the frames the logo and the words start in, then ends the wait
    /// for worktrees.
    _wake: Option<Task<()>>,
    /// Writes the afterimage once changes settle.
    saving: Option<Task<()>>,
    /// The afterimage as it is on disk, as far as is known.
    stored: Option<Stored>,
}

impl Dimmed {
    pub fn new() -> Self {
        Self {
            ghost: None,
            was: false,
            opened: Instant::now(),
            drawn: None,
            live: None,
            revealed: None,
            rows_live: None,
            frame: 0,
            over: true,
            _wake: None,
            saving: None,
            stored: None,
        }
    }

    fn logo_delay(&self) -> Duration {
        match self.was {
            true => LOGO_DELAY_DIMMED,
            false => LOGO_DELAY,
        }
    }

    /// The opacity of what brightens from `live` on.
    fn opacity(&self, live: Option<Instant>, still: bool) -> f32 {
        let from = if self.was { DIMMED } else { 0. };
        match live {
            _ if self.over => 1.,
            None if self.was => DIMMED,
            // Without an afterimage there is nothing to dim: what works
            // while the window loads shows as it is.
            None => 1.,
            Some(_) if still => 1.,
            Some(live) => from + (1. - from) * since(live, BRIGHTEN),
        }
    }

    /// The logo's gap and opacity, if it shows.
    fn mark(&self, still: bool) -> Option<(f32, f32)> {
        let delay = self.logo_delay();
        let now = Instant::now();
        // One that isn't there by then stays away.
        if self.live.unwrap_or(now) < self.opened + delay {
            return None;
        }
        let until = self.revealed.unwrap_or(now);
        let after = self.revealed.map(|r| now - r);
        launch_logo::mark(until - self.opened, delay, after, still)
    }

    /// Whether the logo showed as the main area took over.
    fn had_logo(&self) -> bool {
        (self.live).is_some_and(|live| live >= self.opened + self.logo_delay())
    }

    /// How much of the main area's content is still covered.
    fn cover(&self, still: bool) -> f32 {
        let Some(revealed) = self.revealed else {
            return 1.;
        };
        let quick = (self.drawn).is_some_and(|drawn| revealed < drawn + QUICK);
        if still || (quick && !self.had_logo()) {
            return 0.;
        }
        let (from, over) = match self.had_logo() {
            true => (revealed + launch_logo::GONE, REVEAL_AFTER_LOGO),
            false => (revealed, REVEAL),
        };
        match Instant::now().checked_duration_since(from) {
            None => 1.,
            Some(_) => 1. - since(from, over),
        }
    }
}

/// How far along `over` the time since `from` is, eased out.
pub(super) fn since(from: Instant, over: Duration) -> f32 {
    launch_logo::ease_out(from.elapsed().as_secs_f32() / over.as_secs_f32())
}

impl Shell {
    /// Takes up the last run's afterimage, before the first frame: its
    /// theme and sizes, then its rows. A window opened again has the live
    /// ones, and a server's view has none: the afterimage is this machine's.
    pub(super) fn begin_launch(&mut self, cx: &mut Context<Self>) {
        if !self.host.id().is_local() {
            return;
        }
        self.dimmed.stored = Stored::read(&self.paths.data_dir);
        cx.on_app_quit(|this: &mut Self, cx| {
            this.save_afterimage(cx);
            async {}
        })
        .detach();
        let live = self.hub.read(cx).view(&self.index);
        if matches!(live, Some((View::Index(_), _))) {
            return;
        }
        self.dimmed.over = false;
        if let Some(stored) = self.dimmed.stored.take() {
            self.take_ghost(&stored, cx);
            self.dimmed.stored = Some(stored);
        }
        let delay = self.dimmed.logo_delay();
        self.dimmed._wake = Some(cx.spawn(async move |this, cx| {
            for wait in [delay, WORDS_DELAY] {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        }));
    }

    fn take_ghost(&mut self, stored: &Stored, cx: &mut Context<Self>) {
        if let Some(look) = &stored.look {
            chasm_ui::theme::set_custom_themes(look.custom_themes.clone(), cx);
            chasm_ui::theme::set_theme_config(look.theme, look.light_theme, look.dark_theme, cx);
            self.text_size.base = look.text_size;
            self.sidebar_sort_config = look.sidebar_sort;
            self.hide_project_chevrons = look.hide_project_chevrons;
            self.compact_worktrees = look.compact_worktrees;
            self.project_icons.set_on(look.project_icons);
            self.project_icons.set_side(look.project_icon_size);
        }
        self.project_icons.preload(&stored.icons, cx);
        let display = stored.display.as_deref();
        self.text_size.offset = crate::text_size::parse(display);
        chasm_ui::theme::set_zoom(self.text_size.scale(), cx);
        self.sidebar_hidden = sidebar::hidden_in(display);
        self.sort_choice = sidebar::SortChoice::read(display);
        let all = SidebarModel::rebuild(&stored.rows, None);
        let model = match &stored.profile {
            Some(profile) if all.multi() => all.scoped_with(profile, None),
            _ => all,
        };
        let view = stored.view();
        self.dimmed.ghost = Some(Ghost {
            worktree: workspace::selected_worktree(&view).cloned(),
            selected: workspace::selected_place(&view).map(|p| p.shows),
            folds: Folds::parse(stored.folds.as_deref()),
            attention: stored.attention,
            model: Rc::new(model),
            view,
        });
        self.dimmed.was = true;
    }

    /// Starts over as a launch dimming `rows` does.
    #[cfg(test)]
    pub(super) fn dim_for_test(&mut self, rows: &[Row], cx: &mut Context<Self>) {
        let view = WorkspaceView::default();
        let stored = Stored::neutral(rows, &view, &self.folds, false, Default::default());
        self.dimmed = Dimmed::new();
        self.dimmed.over = false;
        self.take_ghost(&stored, cx);
        self.dimmed.stored = Some(stored);
    }

    /// Has the launch have begun `ago`.
    #[cfg(test)]
    pub(super) fn age_launch_for_test(&mut self, ago: Duration) {
        self.dimmed.opened = Instant::now() - ago;
    }

    /// Ends the launch, whose fades run on the real clock.
    #[cfg(test)]
    pub(super) fn end_launch_for_test(&mut self, cx: &mut Context<Self>) {
        self.dimmed.ghost = None;
        self.dimmed.over = true;
        self.sidebar_rev += 1;
        cx.notify();
    }

    /// The afterimage, while it stands in for the live rows.
    pub(super) fn ghost(&self) -> Option<&Ghost> {
        self.dimmed.ghost.as_ref()
    }

    /// Whether the sidebar's rows are only drawn, so nothing in it acts but
    /// what works while the window loads.
    pub(super) fn launch_holds(&self) -> bool {
        self.dimmed.ghost.is_some()
    }

    /// Whether the live rows are kept back for the workspace, which has their
    /// order and profile, with no afterimage to show meanwhile.
    pub(super) fn rows_wait(&self) -> bool {
        !self.dimmed.over && !self.dimmed.was && self.dimmed.rows_live.is_none()
    }

    /// Whether the main area's content is still under [`Self::launch_veil`].
    pub(super) fn launch_veiled(&self, cx: &App) -> bool {
        !self.dimmed.over && !self.paged() && self.dimmed.cover(cx.reduce_motion()) > 0.
    }

    /// Changes with each frame of the launch the pane has to draw.
    pub(super) fn launch_frame(&self) -> u64 {
        self.dimmed.frame
    }

    /// How the sidebar shows its rows and what waits for them.
    pub(super) fn sidebar_rest(&self, cx: &App) -> sidebar::Rest {
        let rows = (self.dimmed).opacity(self.dimmed.rows_live, cx.reduce_motion());
        sidebar::Rest {
            opacity: if self.dimmed.was { rows } else { 1. },
            rows,
            holds: self.launch_holds(),
            attention_room: self.ghost().is_some_and(|g| g.attention),
        }
    }

    /// How the tab strip shows its tabs.
    pub(super) fn tabs_rest(&self, cx: &App) -> sidebar::Rest {
        let opacity = (self.dimmed).opacity(self.dimmed.live, cx.reduce_motion());
        sidebar::Rest {
            opacity,
            rows: opacity,
            holds: false,
            attention_room: false,
        }
    }

    /// The live rows and workspace take over once both are in. Later
    /// changes are for the next launch's afterimage.
    pub(super) fn launch_views_changed(&mut self, cx: &mut Context<Self>) {
        if !self.host.id().is_local() {
            return;
        }
        self.forget_gone_sessions(cx);
        if self.unloaded() {
            return;
        }
        if !self.dimmed.over && self.dimmed.live.is_none() {
            self.dimmed.live = Some(Instant::now());
            self.dimmed._wake = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNREAD_WAIT).await;
                let _ = this.update(cx, |this, cx| this.launch_rows_live(cx));
            }));
            cx.notify();
        }
        if !self.worktrees_unread() || self.dimmed.ghost.is_none() {
            self.launch_rows_live(cx);
        }
        if self.dimmed.saving.is_none() {
            self.dimmed.saving = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SETTLE).await;
                let _ = this.update(cx, |this, cx| this.save_afterimage(cx));
            }));
        }
    }

    fn worktrees_unread(&self) -> bool {
        self.model.projects.iter().any(|p| p.worktrees_unread)
    }

    /// The live rows take over from the afterimage's.
    fn launch_rows_live(&mut self, cx: &mut Context<Self>) {
        if self.dimmed.over || self.dimmed.rows_live.is_some() {
            return;
        }
        self.dimmed.rows_live = Some(Instant::now());
        // Nothing dims the list now, which it finds from this.
        self.sidebar_rev += 1;
        if let Some(ghost) = self.dimmed.ghost.take()
            && !cx.reduce_motion()
        {
            // The resting glyphs cross into what the agents do.
            crate::status_fade::note_changes_for(self.host.id(), &ghost.model, &self.model);
        }
        cx.notify();
    }

    /// Takes sessions there are none of any more out of the afterimage on
    /// disk, whose titles go with them: those deleted just now, and as the
    /// app starts, those deleted while it wasn't running.
    fn forget_gone_sessions(&mut self, cx: &App) {
        let hub = self.hub.read(cx);
        let Some((View::Index(rows), true)) = hub.view(&self.index) else {
            return;
        };
        let there: HashSet<_> = (rows.values())
            .filter_map(|r| match r {
                Row::Session(s) => Some(s.id),
                _ => None,
            })
            .collect();
        if let Some(kept) = (self.dimmed.stored.as_ref()).and_then(|s| s.without_gone(&there)) {
            self.store_afterimage(kept);
        }
    }

    fn store_afterimage(&mut self, stored: Stored) {
        let Some(bytes) = stored.to_bytes() else {
            return;
        };
        if afterimage::write(&self.paths.data_dir, &bytes) {
            self.dimmed.stored = Some(stored);
        }
    }

    /// Writes the afterimage of what shows now, if it changed and its
    /// worktrees are read.
    fn save_afterimage(&mut self, cx: &mut Context<Self>) {
        self.dimmed.saving = None;
        if self.unloaded() || self.worktrees_unread() {
            return;
        }
        let hub = self.hub.read(cx);
        let (Some((View::Index(rows), true)), Some((View::Workspace(view), true))) =
            (hub.view(&self.index), hub.view(&self.workspace))
        else {
            return;
        };
        let summary = self.focus_model(cx).attention;
        let attention = summary.needs_you + summary.unread > 0;
        let icons = self.project_icons.stored();
        let stored = Stored::neutral(rows.values(), view, &self.folds, attention, icons);
        if self.dimmed.stored.as_ref() != Some(&stored) {
            self.store_afterimage(stored);
        }
    }

    /// Moves the launch on for this frame, and asks for the next while any
    /// of it moves.
    pub(super) fn advance_launch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dimmed.over {
            return;
        }
        self.dimmed.frame += 1;
        let still = cx.reduce_motion();
        let ready = self.hub.read(cx).state().can_act();
        let launch = &mut self.dimmed;
        launch.drawn.get_or_insert_with(Instant::now);
        if launch.revealed.is_none()
            && (launch.live).is_some_and(|live| ready || live.elapsed() >= CHAT_WAIT)
        {
            launch.revealed = Some(Instant::now());
        }
        let main_done = launch.cover(still) <= 0.;
        let rows_done = (launch.rows_live).is_some_and(|l| still || l.elapsed() >= BRIGHTEN);
        if main_done && rows_done {
            launch.over = true;
            launch._wake = None;
            return;
        }
        let moves = (launch.live.is_some() && !main_done)
            || (launch.rows_live.is_some() && !rows_done)
            || (!still && launch.live.is_none() && launch.mark(still).is_some());
        if moves && (self.dimmed.live.is_some() || self.launch_waits(cx).is_some()) {
            window.request_animation_frame();
        }
    }

    /// What lies over the main area while a launch waits, and as its
    /// content comes in. It takes no clicks.
    pub(super) fn launch_veil(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if self.dimmed.over || self.paged() {
            return None;
        }
        let still = cx.reduce_motion();
        let waits = match self.dimmed.live {
            None => Some(self.launch_waits(cx)?),
            Some(_) => None,
        };
        let cover = self.dimmed.cover(still);
        if cover <= 0. {
            return None;
        }
        let words = waits.and_then(|line| {
            let from = self.dimmed.opened + self.dimmed.logo_delay() + WORDS_DELAY;
            let waited = Instant::now().checked_duration_since(from)?;
            let opacity = match still {
                true => 1.,
                false => launch_logo::ease_out(waited.as_secs_f32() / WORDS_IN.as_secs_f32()),
            };
            Some(words(line, opacity))
        });
        let mark = self.dimmed.mark(still).map(|(gap, opacity)| {
            div()
                .debug_selector(|| "launch-logo".to_owned())
                .relative()
                .size(style::r(launch_logo::MARK))
                .child(launch_logo::paint(
                    gap,
                    opacity,
                    chasm_ui::theme::is_dark(cx),
                ))
                .children(words)
        });
        // The strip isn't covered: its tabs brighten.
        let strip = style::r(tabs::HEIGHT).to_pixels(window.rem_size());
        let row = px(titlebar::ROW_HEIGHT);
        let top = match self.shows_strip(cx) {
            true if self.strip_is_title_bar() => strip.max(row),
            true => strip,
            // The window's own buttons stay as they are.
            false if self.controls.is_client() => row,
            false => px(0.),
        };
        let covered = self.dimmed.live.is_some().then(|| {
            div()
                .debug_selector(|| "launch-cover".to_owned())
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top(top)
                .bg(style::alpha(style::bg(), cover))
        });
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .children(covered)
                .children(mark)
                .into_any_element(),
        )
    }

    /// The tab strip as last seen, which does nothing.
    pub(super) fn ghost_strip(&self, cx: &mut Context<Self>) -> Option<Stateful<gpui::Div>> {
        let ghost = self.ghost()?;
        let worktree = ghost.worktree.clone()?;
        let layout = ghost.view.layouts.get(&worktree)?;
        let tabs = workspace::tabs(layout, &ghost.model, |_| sidebar::Mark::None);
        Some(tabs::render(
            tabs::Props {
                host: self.host.id().clone(),
                worktree,
                tabs,
                drop: None,
                opening: None,
                can_act: false,
                renaming: None,
                popup: None,
                drag: self.drag.clone(),
                lead: self.title_lead(cx),
                trail: self.main_trail().map(IntoElement::into_any_element),
                title_bar: self.strip_is_title_bar(),
                rest: sidebar::Rest {
                    holds: true,
                    ..self.tabs_rest(cx)
                },
            },
            |_, _, _| {},
        ))
    }
}

/// What a launch waits for, centred under the logo.
fn words(line: String, opacity: f32) -> impl IntoElement {
    const ROOM: f32 = 320.;
    div()
        .debug_selector(|| "launch-line".to_owned())
        .absolute()
        .top(style::r(launch_logo::MARK + 20.))
        .left(style::r((launch_logo::MARK - ROOM) / 2.))
        .w(style::r(ROOM))
        .text_center()
        .whitespace_nowrap()
        .ty(style::ty::UI)
        .text_color(style::muted())
        .opacity(opacity)
        .children(crate::dev_control::maybe_target(|| "launch-line"))
        .child(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cover as the content comes, `wait` after the first frame.
    fn cover_after(wait: Duration) -> f32 {
        let revealed = Instant::now();
        let mut launch = Dimmed::new();
        launch.was = true;
        launch.over = false;
        launch.opened = revealed - wait;
        launch.drawn = Some(revealed - wait);
        launch.live = Some(revealed);
        launch.revealed = Some(revealed);
        launch.cover(false)
    }

    #[test]
    fn content_that_comes_at_once_isnt_held_back_by_a_fade() {
        assert_eq!(cover_after(Duration::from_millis(60)), 0.);
        assert!(cover_after(Duration::from_millis(400)) > 0.);
        // The logo goes first.
        assert_eq!(cover_after(Duration::from_secs(3)), 1.);
    }
}
