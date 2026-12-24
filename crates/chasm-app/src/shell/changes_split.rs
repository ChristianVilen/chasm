//! The line between the main area and the changes panel beside it.
//!
//! The panel takes [`SHARE`] of the room they have until the line is
//! dragged, or moved by the resize keys while the panel has the keys.
//! The share chosen then is one for every panel, and chasmd keeps it
//! under the `changes_panel_share` key of the `display` blob beside the
//! text size; a double-click on the line goes back to [`SHARE`]. In a
//! room too narrow for the share each side keeps its least, and the
//! share is kept for when there is room again.

use chasm_protocol::layout::{Direction, Ratio};
use gpui::{DragMoveEvent, EmptyView};

use super::*;
use crate::display_blob;
use crate::side_line::side_line;

/// The panel's share of the room until its line is dragged.
const SHARE: f32 = 0.45;
/// The least the panel keeps, in design pixels.
const LEAST_PANEL: f32 = 320.;
/// The least the main area keeps, in design pixels: a chat's header and
/// composer.
const LEAST_MAIN: f32 = 320.;
/// The key of the `display` blob the chosen share is kept under.
const SHARE_KEY: &str = "changes_panel_share";

/// The panel's share of the room as last chosen, in thousandths; `None`
/// for [`SHARE`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct PanelShare(Option<u16>);

impl PanelShare {
    pub(super) fn parse(blob: Option<&str>) -> Self {
        Self(display_blob::share(blob, SHARE_KEY))
    }

    pub(super) fn patch(self, blob: Option<&str>) -> Option<String> {
        display_blob::with_number(blob, SHARE_KEY, self.0.map(u64::from))
    }

    fn get(self) -> f32 {
        self.0.map_or(SHARE, |s| f32::from(s) / 1000.)
    }
}

/// The room the main area and the panel share, and the least each keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Room {
    width: Pixels,
    main: Pixels,
    panel: Pixels,
}

impl Room {
    /// The panel's width, `wanted` wide if both sides keep their least. A
    /// room too narrow for both is shared as their leasts are.
    fn fit(self, wanted: Pixels) -> Pixels {
        let least = self.main + self.panel;
        if self.width <= least {
            return self.width.max(px(0.)) * (self.panel / least);
        }
        wanted.max(self.panel).min(self.width - self.main)
    }
}

/// The line pressed at `x` with the panel `width` wide in `room`.
#[derive(Clone, Copy, Debug)]
struct Press {
    x: Pixels,
    width: Pixels,
    room: Room,
}

/// A drag of the line.
struct LineDrag;

/// The panel's chosen share, and what its line keeps while dragged.
#[derive(Default)]
pub(super) struct ChangesSplit {
    pub(super) share: PanelShare,
    pressed: Option<Press>,
    /// The panel's width while the line is dragged, until it is let go.
    dragged: Option<Pixels>,
}

impl Shell {
    fn changes_room(&self, window: &Window) -> Room {
        let rem = window.rem_size();
        let sidebar = style::r(self.sidebar_width).to_pixels(rem);
        Room {
            width: titlebar::content_bounds(window).size.width - sidebar,
            main: style::r(LEAST_MAIN).to_pixels(rem),
            panel: style::r(LEAST_PANEL).to_pixels(rem),
        }
    }

    /// The panel's width in `room`: as dragged, or its share.
    fn changes_width(&self, room: Room) -> Pixels {
        let split = &self.changes_split;
        room.fit(split.dragged.unwrap_or(room.width * split.share.get()))
    }

    /// Tells the changes panel the width this frame gives it, by which it
    /// chooses its layout.
    pub(super) fn tell_changes_width(&self, window: &Window, cx: &mut Context<Self>) {
        let Some(changes) = self.shown_changes() else {
            return;
        };
        let room = self.changes_room(window);
        let width = match self.changes_maximised() {
            true => room.width,
            // Less its border.
            false => self.changes_width(room) - px(1.),
        };
        changes.update(cx, |changes, _| changes.set_width(width));
    }

    /// `main` with the changes panel `changes` at its right, the line
    /// between them. The panel is cached here, in the window's frame.
    pub(super) fn beside_changes(
        &self,
        main: AnyElement,
        changes: Entity<crate::changes::ChangesView>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let filled = StyleRefinement::default().size_full();
        let changes = chasm_ui::float::cached(changes, filled, window, cx);
        let room = self.changes_room(window);
        let share = self.changes_width(room) / room.width.max(px(1.));
        let dragging = self.changes_split.dragged.is_some();
        let line = side_line("changes-divider", dragging)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.press_changes_line(event, window, cx);
                }),
            )
            .on_drag(LineDrag, |_, _, _, cx| cx.new(|_| EmptyView));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<LineDrag>, _, cx| {
                this.move_changes_line(event.event.position.x, cx)
            }))
            .child(main)
            .child(
                div()
                    .debug_selector(|| "changes-panel".into())
                    .relative()
                    .flex_none()
                    .w(relative(share))
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_l_1()
                    .border_color(gpui::transparent_black())
                    .children(self.changes_title_row())
                    .child(div().flex_1().min_h_0().child(changes))
                    .child(line),
            )
    }

    fn press_changes_line(
        &mut self,
        event: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.changes_split.dragged = None;
        self.changes_split.pressed = None;
        if event.click_count == 2 {
            self.choose_changes_share(PanelShare(None), cx);
        } else {
            let room = self.changes_room(window);
            self.changes_split.pressed = Some(Press {
                x: event.position.x,
                width: self.changes_width(room),
                room,
            });
        }
        cx.notify();
    }

    fn move_changes_line(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(press) = self.changes_split.pressed else {
            return;
        };
        let width = Some(press.room.fit(press.width + (press.x - x)));
        if self.changes_split.dragged != width {
            self.changes_split.dragged = width;
            cx.notify();
        }
    }

    /// Lets go of the line at `x`, keeping the share it was dragged to.
    /// GPUI starts a drag in the move that crosses its threshold and
    /// reports moves only after it, so a quick drag has its width set
    /// here.
    pub(super) fn release_changes_line(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if cx.has_active_drag() {
            self.move_changes_line(x, cx);
        }
        let Some(press) = self.changes_split.pressed.take() else {
            return;
        };
        if let Some(width) = self.changes_split.dragged.take() {
            let share = display_blob::thousandths(width / press.room.width);
            self.choose_changes_share(PanelShare(Some(share)), cx);
        }
        cx.notify();
    }

    /// Whether `cmd` moves the line: a resize key pressed with the keys in
    /// the panel, or a prefix that took them from it.
    pub(super) fn resizes_changes(&self, cmd: prefix::Cmd, window: &Window, cx: &App) -> bool {
        let Some(changes) = self.shown_changes() else {
            return false;
        };
        let taken = (self.prefix.origin())
            .is_some_and(|origin| changes.focus_handle(cx).contains(origin, window));
        matches!(cmd, prefix::Cmd::Resize(_))
            && !self.changes_maximised()
            && (taken || self.panel_has_keys(window, cx))
    }

    /// Moves the line one step to `direction`, as the resize keys move a
    /// split's divider.
    pub(super) fn step_changes_line(
        &mut self,
        direction: Direction,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let step = match direction {
            Direction::Left => Ratio::STEP,
            Direction::Right => -Ratio::STEP,
            Direction::Up | Direction::Down => return,
        };
        // A pressed line is the mouse's.
        if self.changes_split.pressed.is_some() {
            return;
        }
        let room = self.changes_room(window);
        let shown = self.changes_width(room);
        let width = room.fit(shown + room.width * (step as f32 / 1000.));
        if width != shown {
            let share = display_blob::thousandths(width / room.width);
            self.choose_changes_share(PanelShare(Some(share)), cx);
        }
    }

    fn choose_changes_share(&mut self, share: PanelShare, cx: &mut Context<Self>) {
        if self.changes_split.share != share {
            self.changes_split.share = share;
            self.display_dirty = true;
            self.save_display_state(cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, Modifiers, MouseMoveEvent, TestAppContext, VisualTestContext, point, size};

    use super::*;
    use crate::shell::sidebar_view::tests::{index_events, mount, rows};

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
        }
        cx.run_until_parked();
    }

    fn opened(
        cx: &mut TestAppContext,
        width: f32,
    ) -> (gpui::Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| crate::shell::init(cx));
        cx.simulate_resize(size(px(width), px(800.)));
        shell.update_in(cx, |s, window, cx| s.toggle_changes(window, cx));
        settle(cx);
        (shell, cx)
    }

    fn panel(cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.debug_bounds("changes-panel").expect("the panel")
    }

    fn line(cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.debug_bounds("changes-divider").expect("its line")
    }

    fn room(shell: &gpui::Entity<Shell>, cx: &mut VisualTestContext) -> Room {
        cx.update(|window, cx| shell.read(cx).changes_room(window))
    }

    fn share(shell: &gpui::Entity<Shell>, cx: &mut VisualTestContext) -> Option<u16> {
        shell.read_with(cx, |s, _| s.changes_split.share.0)
    }

    fn near(a: Pixels, b: Pixels) {
        assert!((a - b).abs() <= px(1.5), "{a:?} isn't {b:?}");
    }

    #[gpui::test]
    fn the_share_is_read_and_stored_with_the_sizes(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};

        let (shell, cx) = opened(cx, 1600.);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = |topic, cx: &mut VisualTestContext| {
            hub.read_with(cx, |hub, _| hub.handle(&topic).unwrap())
        };
        let index = handle(Topic::Index {}, cx);
        let workspace = handle(Topic::Workspace {}, cx);
        let sub = SubId(2);
        let display = r#"{"text_size_offset":0,"changes_panel_share":600}"#;
        let body = TopicSnapshot::Workspace {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: None,
            display: Some(display.to_owned()),
            config: None,
            rows: Vec::new(),
        };
        let events = vec![
            Event::Resubscribed {
                handle: workspace,
                sub,
            },
            Event::Topic {
                handle: workspace,
                msg: ServerMsg::Snapshot { sub, seq: 0, body },
            },
        ];
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows(1, 0)), cx);
            hub.apply_events(events, cx);
        });
        settle(cx);
        let sent =
            |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.display_sent.is_some());
        assert_eq!(share(&shell, cx), Some(600));
        assert!(!sent(cx), "a share read isn't stored again");
        near(panel(cx).size.width, room(&shell, cx).width * 0.6);

        drag(cx, 100., 4);
        assert!(share(&shell, cx).is_some_and(|s| s < 600));
        assert!(sent(cx));
    }

    /// Drags the line `by` to the right in `steps` moves.
    fn drag(cx: &mut VisualTestContext, by: f32, steps: usize) {
        let from = line(cx).center();
        let to = from + point(px(by), px(0.));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for step in 1..=steps {
            cx.simulate_event(MouseMoveEvent {
                position: from + (to - from).map(|c| c * (step as f32 / steps as f32)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            });
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        settle(cx);
    }

    fn double_click(cx: &mut VisualTestContext) {
        let position = line(cx).center();
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
        }
        settle(cx);
    }

    #[test]
    fn both_sides_keep_their_least() {
        let room = |width| Room {
            width: px(width),
            main: px(300.),
            panel: px(200.),
        };
        assert_eq!(room(1000.).fit(px(450.)), px(450.));
        assert_eq!(room(1000.).fit(px(10.)), px(200.));
        assert_eq!(room(1000.).fit(px(990.)), px(700.));
        // Without room for both, they share it as their leasts are, from
        // the width where both just fit.
        near(room(500.).fit(px(450.)), px(200.));
        near(room(250.).fit(px(450.)), px(100.));
        assert_eq!(room(0.).fit(px(450.)), px(0.));
    }

    #[test]
    fn the_share_is_kept_beside_the_sizes() {
        let blob = PanelShare(Some(620)).patch(Some(r#"{"text_size_offset":1}"#));
        assert_eq!(PanelShare::parse(blob.as_deref()), PanelShare(Some(620)));
        let reset = PanelShare(None).patch(blob.as_deref());
        assert_eq!(reset.as_deref(), Some(r#"{"text_size_offset":1}"#));
        let unreadable = PanelShare::parse(Some(r#"{"changes_panel_share":4000}"#));
        assert_eq!(unreadable, PanelShare(None));
    }

    #[gpui::test]
    fn the_panel_and_the_pane_draw_apart(cx: &mut TestAppContext) {
        use crate::changes::RENDERS;
        use crate::shell::tests::panes;

        let (shell, cx) = opened(cx, 1600.);
        let changes = shell.read_with(cx, |s, _| s.shown_changes().cloned().unwrap());
        let drawn = |id: Option<gpui::EntityId>, cx: &mut VisualTestContext| {
            let before = (panes(), RENDERS.with(std::cell::Cell::get));
            cx.update(|window, cx| match id {
                Some(id) => cx.notify(id),
                None => window.refresh(),
            });
            cx.run_until_parked();
            let after = (panes(), RENDERS.with(std::cell::Cell::get));
            (after.0 - before.0, after.1 - before.1)
        };
        assert_eq!(drawn(None, cx), (1, 1));
        assert_eq!(drawn(Some(changes.entity_id()), cx), (0, 1));
        assert_eq!(drawn(Some(shell.entity_id()), cx), (1, 0));
        // Over the whole pane, it is drawn as part of it.
        shell.update_in(cx, |s, window, cx| s.maximise_changes(None, window, cx));
        settle(cx);
        assert_eq!(drawn(Some(changes.entity_id()), cx), (1, 1));
        shell.update_in(cx, |s, window, cx| s.maximise_changes(None, window, cx));
        settle(cx);
        assert_eq!(drawn(Some(changes.entity_id()), cx), (0, 1));
    }

    #[gpui::test]
    fn dragging_the_line_sizes_the_panel_and_a_double_click_resets_it(cx: &mut TestAppContext) {
        let (shell, cx) = opened(cx, 1600.);
        let whole = room(&shell, cx).width;
        near(panel(cx).size.width, whole * SHARE);
        near(panel(cx).right(), px(1600.));
        near(line(cx).center().x, panel(cx).left() + px(0.5));
        assert_eq!(line(cx).size.width, px(9.));

        // A click alone chooses nothing.
        drag(cx, 0., 0);
        assert_eq!(share(&shell, cx), None);

        drag(cx, -150., 4);
        near(panel(cx).size.width, whole * SHARE + px(150.));
        assert!(share(&shell, cx).is_some());
        // One quick move, let go where it started the drag.
        drag(cx, 90., 1);
        near(panel(cx).size.width, whole * SHARE + px(60.));

        // Another opening and a maximised one come back as wide.
        let width = panel(cx).size.width;
        for _ in 0..2 {
            shell.update_in(cx, |s, window, cx| s.toggle_changes(window, cx));
            settle(cx);
        }
        assert_eq!(panel(cx).size.width, width);
        for max in [true, false] {
            shell.update_in(cx, |s, window, cx| {
                s.maximise_changes(Some(max), window, cx)
            });
            settle(cx);
        }
        assert_eq!(panel(cx).size.width, width);

        double_click(cx);
        assert_eq!(share(&shell, cx), None);
        near(panel(cx).size.width, whole * SHARE);
    }

    #[gpui::test]
    fn a_narrow_room_keeps_both_sides_and_the_chosen_share(cx: &mut TestAppContext) {
        let (shell, cx) = opened(cx, 1600.);
        drag(cx, 2000., 4);
        near(panel(cx).size.width, room(&shell, cx).panel);
        drag(cx, -2000., 4);
        let wide = room(&shell, cx);
        near(panel(cx).size.width, wide.width - wide.main);
        let chosen = share(&shell, cx);

        // The window made narrow: the chat keeps its least.
        cx.simulate_resize(size(px(1000.), px(800.)));
        settle(cx);
        let narrow = room(&shell, cx);
        near(panel(cx).size.width, narrow.width - narrow.main);
        // The sidebar hidden and shown again moves the room, not the share.
        for _ in 0..2 {
            shell.update_in(cx, |s, window, cx| s.toggle_sidebar(window, cx));
            settle(cx);
            let now = room(&shell, cx);
            near(panel(cx).size.width, now.width - now.main);
        }
        assert_eq!(share(&shell, cx), chosen);
        cx.simulate_resize(size(px(1600.), px(800.)));
        settle(cx);
        near(panel(cx).size.width, wide.width - wide.main);
    }

    #[gpui::test]
    fn the_resize_keys_move_the_line_while_the_panel_has_the_keys(cx: &mut TestAppContext) {
        let (shell, cx) = opened(cx, 1600.);
        let whole = room(&shell, cx).width;
        let press = |direction, cx: &mut VisualTestContext| {
            cx.dispatch_action(Run(prefix::Cmd::Resize(direction)));
            settle(cx);
        };
        press(Direction::Left, cx);
        assert_eq!(share(&shell, cx), Some(490));
        near(panel(cx).size.width, whole * 0.49);
        press(Direction::Right, cx);
        press(Direction::Right, cx);
        assert_eq!(share(&shell, cx), Some(410));
        press(Direction::Up, cx);
        assert_eq!(share(&shell, cx), Some(410));
        // The prefix's resize mode, which holds the keys itself.
        cx.simulate_keystrokes("ctrl-f r h h");
        settle(cx);
        assert_eq!(share(&shell, cx), Some(490));
        cx.simulate_keystrokes("q");
        // Elsewhere they are the panes'.
        let elsewhere = shell.read_with(cx, |s, _| s.focus.clone());
        cx.update(|window, cx| window.focus(&elsewhere, cx));
        press(Direction::Left, cx);
        assert_eq!(share(&shell, cx), Some(490));
    }

    /// How a frame laid the panel out.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Layout {
        /// The files' tree beside the diff.
        Wide,
        /// A flat list of the files over the diff.
        Narrow,
    }

    /// The layout of the frame drawn last. The tree's rows and the column
    /// it is in must agree.
    #[track_caller]
    fn layout(shell: &gpui::Entity<Shell>, cx: &mut VisualTestContext) -> Layout {
        let view = shell.read_with(cx, |s, _| s.shown_changes().cloned().unwrap());
        crate::changes::tests::went_by_its_widths(&view, cx);
        let files = cx.debug_bounds("changes-tree").expect("the files");
        let whole = cx.debug_bounds("changes-diff-area").expect("the diff");
        let tree = cx.debug_bounds("changes-dir-src").is_some();
        let beside = files.right() <= whole.left() + px(1.);
        assert_eq!(tree, beside, "the rows aren't the layout's");
        match beside {
            true => Layout::Wide,
            false => Layout::Narrow,
        }
    }

    /// The layouts of the frame just drawn and of those it asks for, until
    /// one asks for none.
    #[track_caller]
    fn frames(shell: &gpui::Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Layout> {
        let mut frames = vec![layout(shell, cx)];
        while cx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
            frames.push(layout(shell, cx));
            assert!(frames.len() < 20, "it goes on drawing");
            // The shadows at the lists' edges fade in by the clock.
            std::thread::sleep(style::motion::FADE / 6);
        }
        frames
    }

    /// The panel open beside a chat, with files in directories.
    fn with_files(
        cx: &mut TestAppContext,
        width: f32,
    ) -> (gpui::Entity<Shell>, &mut VisualTestContext) {
        cx.update(crate::changes::init);
        let (shell, cx) = crate::shell::subagent_tests::shown(cx);
        cx.simulate_resize(size(px(width), px(800.)));
        shell.update_in(cx, |s, window, cx| {
            s.loose = None;
            s.worktree = Some(WorktreeRef {
                project: chasm_protocol::ProjectId("p".into()),
                path: "/repo".into(),
            });
            s.toggle_changes(window, cx);
        });
        settle(cx);
        let view = shell.read_with(cx, |s, _| s.shown_changes().cloned().unwrap());
        let paths = ["README", "src/a.rs", "src/ui/b.rs"];
        crate::changes::tests::listed_files(&view, &paths, cx);
        settle(cx);
        assert!(frames(&shell, cx).iter().all(|l| *l == Layout::Narrow));
        (shell, cx)
    }

    fn maximise(shell: &gpui::Entity<Shell>, max: bool, cx: &mut VisualTestContext) {
        shell.update_in(cx, |s, window, cx| {
            s.maximise_changes(Some(max), window, cx)
        });
    }

    #[track_caller]
    fn every(shell: &gpui::Entity<Shell>, wanted: Layout, cx: &mut VisualTestContext) {
        let frames = frames(shell, cx);
        assert!(frames.iter().all(|l| *l == wanted), "{frames:?}");
    }

    #[gpui::test]
    fn maximising_and_restoring_show_their_layout_at_once(cx: &mut TestAppContext) {
        let (shell, cx) = with_files(cx, 1600.);
        for _ in 0..2 {
            maximise(&shell, true, cx);
            every(&shell, Layout::Wide, cx);
            maximise(&shell, false, cx);
            every(&shell, Layout::Narrow, cx);
        }
        // Maximised, there is no room for the wide one here.
        cx.simulate_resize(size(px(1100.), px(800.)));
        every(&shell, Layout::Narrow, cx);
        maximise(&shell, true, cx);
        every(&shell, Layout::Narrow, cx);
    }

    #[gpui::test]
    fn a_maximised_panel_follows_its_width_across_the_limit(cx: &mut TestAppContext) {
        let (shell, cx) = with_files(cx, 1600.);
        maximise(&shell, true, cx);
        every(&shell, Layout::Wide, cx);
        for _ in 0..2 {
            cx.simulate_resize(size(px(1100.), px(800.)));
            every(&shell, Layout::Narrow, cx);
            cx.simulate_resize(size(px(1600.), px(800.)));
            every(&shell, Layout::Wide, cx);
        }
        // The sidebar gives its room to the panel, and takes it.
        cx.simulate_resize(size(px(1100.), px(800.)));
        every(&shell, Layout::Narrow, cx);
        for wanted in [Layout::Wide, Layout::Narrow] {
            shell.update_in(cx, |s, window, cx| s.toggle_sidebar(window, cx));
            every(&shell, wanted, cx);
        }
    }

    #[gpui::test]
    fn a_dragged_line_and_a_changed_text_size_lay_the_panel_out_at_once(cx: &mut TestAppContext) {
        cx.update(chasm_ui::theme::init);
        let (shell, cx) = with_files(cx, 1600.);
        // From too narrow for a wrapped diff to wide enough and back.
        for by in [200., -500., 400.] {
            let from = line(cx).center();
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            for part in [0.3, 0.6, 1.] {
                cx.simulate_event(MouseMoveEvent {
                    position: from + point(px(by * part), px(0.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                });
                every(&shell, Layout::Narrow, cx);
            }
            let to = from + point(px(by), px(0.));
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            every(&shell, Layout::Narrow, cx);
        }
        maximise(&shell, true, cx);
        every(&shell, Layout::Wide, cx);
        // A larger text widens the sidebar, which leaves the panel less.
        cx.simulate_resize(size(px(1140.), px(800.)));
        every(&shell, Layout::Wide, cx);
        for (zoom, wanted) in [(1.2, Layout::Narrow), (1., Layout::Wide)] {
            cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
            every(&shell, wanted, cx);
        }
    }
}
