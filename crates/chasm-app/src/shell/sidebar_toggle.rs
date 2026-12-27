//! Hiding the sidebar to give the main area its width, and showing it
//! again. While it is hidden, the main area's top row starts with what the
//! sidebar's top row held at its left: the window's controls and the
//! button that shows the sidebar, at the same place as the one that hid it.

use super::*;

impl Shell {
    /// Hides the sidebar, or shows it again.
    pub(super) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar_hidden(!self.sidebar_hidden, window, cx);
    }

    /// Hides or shows the sidebar, to be stored. Hiding it leaves the keys
    /// where they are in the main area; when they were nowhere there (a
    /// click in the sidebar leaves them with the window), the selected
    /// pane takes them.
    pub(super) fn set_sidebar_hidden(
        &mut self,
        hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if hidden == self.sidebar_hidden {
            return;
        }
        self.sidebar_hidden = hidden;
        // A menu stays where it opened, which the sidebar's width moved.
        if self.menu.take().is_some() {
            self.focus_selected = true;
        }
        if hidden {
            // No command acts on rows chosen out of sight.
            self.unchoose(cx);
            // Hidden, the pointer can't leave its rows to let the order go.
            self.sort_held = None;
            self.worktree_hover.update(cx, |h, cx| h.dismiss(false, cx));
            if matches!(
                self.pending_rename,
                Some(rename::PendingRename::Project { .. })
            ) {
                self.pending_rename = None;
            }
            if self
                .renaming
                .as_ref()
                .is_some_and(|r| r.project().is_some())
            {
                self.commit_rename(cx);
            }
            if window.focused(cx).is_none_or(|f| f == self.focus) {
                self.focus_selected = true;
            }
        }
        self.display_dirty = true;
        self.save_display_state(cx);
        cx.notify();
    }

    /// The sidebar shows again for a command that changes what it lists,
    /// whose change would otherwise not show.
    pub(super) fn reveal_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar_hidden(false, window, cx);
    }

    /// What starts the main area's top row while the sidebar is hidden:
    /// room for the window's controls, then the button that shows the
    /// sidebar. Its empty space moves the window.
    pub(super) fn title_lead(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.sidebar_hidden {
            return None;
        }
        let this = cx.entity().downgrade();
        Some(
            div()
                .relative()
                .flex_none()
                .h_full()
                .flex()
                .child(
                    self.drag
                        .area("title-lead")
                        .h_full()
                        .pl(self.controls.inset())
                        .pr(style::r(4.))
                        .flex()
                        .items_center()
                        .child(titlebar::sidebar_button(true, move |window, cx| {
                            let _ = this
                                .update(cx, |this, cx| this.set_sidebar_hidden(false, window, cx));
                        })),
                )
                .children(self.controls.render(Actions::close_window))
                .into_any_element(),
        )
    }

    /// The top row of a main area without a tab strip, while the sidebar
    /// is hidden or the window draws its own title bar: the lead, room to
    /// move the window by, then the window's buttons at its right. What is
    /// under it never reaches the window's top corners, which the window
    /// rounds when it draws its frame.
    pub(super) fn title_row(&self, cx: &mut Context<Self>) -> Option<Div> {
        let lead = self.title_lead(cx);
        let trail = self.main_trail();
        if lead.is_none() && trail.is_none() && !self.draws_title_bar() {
            return None;
        }
        Some(
            div()
                .flex_none()
                .h(px(titlebar::ROW_HEIGHT))
                .flex()
                .children(lead)
                .child(self.drag.area("title-space").flex_1().h_full())
                .children(trail),
        )
    }

    /// The window's buttons at the right end of the main area's top row;
    /// none while the changes panel beside it holds them at the window's
    /// right edge.
    pub(super) fn main_trail(&self) -> Option<Div> {
        if self.shown_changes().is_some() && !self.changes_maximised() {
            return None;
        }
        self.controls.render_trailing(Actions::close_window)
    }

    /// The top row of the changes panel beside the main area, while the
    /// window draws its own title bar: room to move the window by, then
    /// the window's buttons at its right.
    pub(super) fn changes_title_row(&self) -> Option<Div> {
        if !self.draws_title_bar() {
            return None;
        }
        Some(
            div()
                .flex_none()
                .h(px(titlebar::ROW_HEIGHT))
                .flex()
                .child(self.drag.area("changes-title-space").flex_1().h_full())
                .children(self.controls.render_trailing(Actions::close_window)),
        )
    }

    /// The window draws its own frame and title bar, on Linux, rather
    /// than the desktop.
    fn draws_title_bar(&self) -> bool {
        matches!(self.controls, titlebar::Controls::Client { .. })
    }

    /// The tab strip is the window's top row while the sidebar is hidden,
    /// and as tall as the sidebar's for the window's buttons.
    pub(super) fn strip_is_title_bar(&self) -> bool {
        self.sidebar_hidden && self.controls != titlebar::Controls::None
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::shell::sidebar_view::tests::mount;

    fn press(cx: &mut VisualTestContext, cmd: prefix::Cmd) {
        cx.dispatch_action(Run(cmd));
        cx.run_until_parked();
    }

    fn hidden(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |shell, _| shell.sidebar_hidden)
    }

    #[gpui::test]
    fn the_command_hides_the_sidebar_and_shows_it_again(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        cx.run_until_parked();
        let shown = cx
            .debug_bounds("sidebar-toggle")
            .expect("the sidebar's button");
        assert!(!hidden(&shell, cx));

        press(cx, prefix::Cmd::ToggleSidebar);
        assert!(hidden(&shell, cx));
        assert_eq!(shell.read_with(cx, |s, _| s.sidebar_width), 0.);
        // The button that shows it again is where the one that hid it was.
        let lead = cx
            .debug_bounds("sidebar-toggle")
            .expect("the main area's button");
        assert_eq!(lead.origin.x, shown.origin.x);

        press(cx, prefix::Cmd::ToggleSidebar);
        assert!(!hidden(&shell, cx));
        assert!(shell.read_with(cx, |s, _| s.sidebar_width) > 0.);
    }

    #[gpui::test]
    fn the_buttons_hide_and_show_the_sidebar(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        cx.run_until_parked();
        let click = |cx: &mut VisualTestContext| {
            let at = cx.debug_bounds("sidebar-toggle").unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        click(cx);
        assert!(hidden(&shell, cx));
        click(cx);
        assert!(!hidden(&shell, cx));
    }

    #[gpui::test]
    fn hiding_from_the_sidebar_gives_the_keys_to_the_main_area(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        cx.run_until_parked();
        // A click in the sidebar leaves the keys with the window.
        let root = shell.read_with(cx, |s, _| s.focus.clone());
        cx.update(|window, cx| window.focus(&root, cx));
        let parked = shell.update_in(cx, |shell, window, cx| {
            shell.set_sidebar_hidden(true, window, cx);
            shell.focus_selected
        });
        assert!(parked, "the selected pane takes the keys");

        // Keys already in the main area stay there.
        shell.update_in(cx, |shell, window, cx| shell.toggle_changes(window, cx));
        cx.run_until_parked();
        let moved = shell.update_in(cx, |shell, window, cx| {
            shell.set_sidebar_hidden(false, window, cx);
            shell.focus_selected = false;
            shell.set_sidebar_hidden(true, window, cx);
            shell.focus_selected
        });
        assert!(!moved);
    }

    #[gpui::test]
    fn the_hidden_sidebar_is_read_and_stored_with_the_sizes(cx: &mut TestAppContext) {
        assert!(!sidebar::hidden_in(None));
        assert!(!sidebar::hidden_in(Some("not json")));
        let blob = sidebar::patch_hidden(true, Some(r#"{"text_size_offset":1}"#)).unwrap();
        assert!(sidebar::hidden_in(Some(&blob)));
        assert!(blob.contains("text_size_offset"));
        let shown = sidebar::patch_hidden(false, Some(&blob)).unwrap();
        assert_eq!(shown, r#"{"text_size_offset":1}"#);
        assert_eq!(sidebar::patch_hidden(true, Some("[]")), None);

        let (shell, cx) = mount(cx);
        cx.run_until_parked();
        press(cx, prefix::Cmd::ToggleSidebar);
        assert!(hidden(&shell, cx));
        assert!(
            shell.read_with(cx, |s, _| s.display_dirty || s.display_sent.is_some()),
            "the hidden sidebar is on its way to be stored"
        );
    }

    /// Delivers a `Workspace` snapshot whose `display` is `display`, with
    /// an `Index` of one project.
    fn load(cx: &mut VisualTestContext, seq: u64, display: &str) {
        load_with(cx, seq, display, None);
    }

    /// [`load`], with `config` as the app's config.
    fn load_with(
        cx: &mut VisualTestContext,
        seq: u64,
        display: &str,
        config: Option<chasm_protocol::AppConfig>,
    ) {
        let rows = crate::shell::sidebar_view::tests::rows(1, 0);
        load_rows(cx, seq, display, config, rows);
    }

    /// [`load_with`], with `rows` as the `Index`.
    pub(in crate::shell) fn load_rows(
        cx: &mut VisualTestContext,
        seq: u64,
        display: &str,
        config: Option<chasm_protocol::AppConfig>,
        rows: Vec<chasm_protocol::Row>,
    ) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        load_rows_of(&hub, cx, seq, display, config, rows);
    }

    /// [`load_rows`] for the machine of `hub`.
    pub(in crate::shell) fn load_rows_of(
        hub: &Entity<SyncHub>,
        cx: &mut VisualTestContext,
        seq: u64,
        display: &str,
        config: Option<chasm_protocol::AppConfig>,
        rows: Vec<chasm_protocol::Row>,
    ) {
        use chasm_client::Event;
        use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};

        use crate::shell::sidebar_view::tests::index_events;
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = hub.read_with(cx, |hub, _| hub.handle(&Topic::Workspace {}).unwrap());
        let body = TopicSnapshot::Workspace {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: None,
            display: Some(display.to_owned()),
            config: config.map(Box::new),
            rows: Vec::new(),
        };
        let sub = SubId(2);
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows), cx);
            hub.apply_events(
                vec![
                    Event::Resubscribed {
                        handle: workspace,
                        sub,
                    },
                    Event::Topic {
                        handle: workspace,
                        msg: ServerMsg::Snapshot { sub, seq, body },
                    },
                ],
                cx,
            );
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_window_opens_with_the_sidebar_as_it_was_kept(cx: &mut TestAppContext) {
        cx.update(chasm_ui::theme::init);
        let (shell, cx) = mount(cx);
        load(cx, 0, r#"{"text_size_offset":1,"sidebar_hidden":true}"#);
        assert!(hidden(&shell, cx));
        assert!(
            !shell.read_with(cx, |s, _| s.display_sent.is_some()),
            "what was read isn't stored again"
        );
        // Only the main area's button shows, at the window's left.
        let button = cx.debug_bounds("sidebar-toggle").unwrap();
        let inset = shell.read_with(cx, |s, _| s.controls.inset());
        assert_eq!(button.origin.x, inset);

        // Showing it stores that, beside the sizes.
        press(cx, prefix::Cmd::ToggleSidebar);
        assert!(!hidden(&shell, cx));
        assert!(shell.read_with(cx, |s, _| s.display_sent.is_some()));
    }

    #[gpui::test]
    fn the_sort_button_s_choice_holds_until_the_config_changes(cx: &mut TestAppContext) {
        use chasm_config::SidebarSort::{Activity, Manual};
        use sidebar::SortChoice;
        let chose = SortChoice {
            sort: Activity,
            over: Manual,
        };
        let blob = SortChoice::patch(Some(chose), Some(r#"{"text_size_offset":1}"#)).unwrap();
        assert_eq!(SortChoice::read(Some(&blob)), Some(chose));
        assert!(blob.contains("text_size_offset"));
        assert_eq!(
            SortChoice::patch(None, Some(&blob)).unwrap(),
            r#"{"text_size_offset":1}"#
        );
        assert_eq!(SortChoice::patch(Some(chose), Some("[]")), None);
        assert_eq!(SortChoice::read(Some("not json")), None);

        cx.update(chasm_ui::theme::init);
        let (shell, cx) = mount(cx);
        let config = |sort| {
            let mut c = crate::shell::tests::theme_app_config(
                Default::default(),
                Default::default(),
                Default::default(),
            );
            c.sidebar_sort = sort;
            Some(c)
        };
        let sort = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.sidebar_order().sort);
        load_with(cx, 0, &blob, config(Manual));
        assert_eq!(sort(cx), Activity);
        assert!(cx.debug_bounds("sidebar-sort").is_some());
        // Picking what the config says is no choice of its own.
        shell.update(cx, |s, cx| s.set_sidebar_sort(Manual, cx));
        assert_eq!(shell.read_with(cx, |s, _| s.sort_choice), None);
        shell.update(cx, |s, cx| s.set_sidebar_sort(Activity, cx));
        assert_eq!(shell.read_with(cx, |s, _| s.sort_choice), Some(chose));
        // A config that changed since wins, and the choice goes.
        load_with(cx, 1, &blob, config(Activity));
        assert_eq!(sort(cx), Activity);
        load_with(cx, 2, &blob, config(Manual));
        assert_eq!(sort(cx), Manual);
    }
}
