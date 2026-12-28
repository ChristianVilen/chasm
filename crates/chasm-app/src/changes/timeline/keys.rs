//! The panel's keys: moving through the commits, the files and the diff,
//! and the sheet that lists them.

use gpui::{KeyBinding, actions};

use super::*;

/// What the arrow keys move in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::changes) enum Area {
    /// The commits, while they are listed.
    #[default]
    List,
    Files,
    Diff,
}

/// How far an arrow key scrolls the diff, in design pixels.
const LINES: f32 = 51.;

actions!(
    changes,
    [
        Up,
        Down,
        /// Takes the next newer commit in.
        ExtendUp,
        ExtendDown,
        Older,
        Newer,
        NextFile,
        PreviousFile,
        NextComment,
        PreviousComment,
        /// Leaves the comment gone to out of what is sent, or takes it in.
        ChooseComment,
        ShowEverything,
        ShowLastTurn,
        ShowUncommitted,
        ByTurn,
        ToggleCommits,
        ToggleFiles,
        /// Refers to what is chosen in the chat.
        ReferChosen,
        CopyHash,
        /// Asks the agent to commit what is uncommitted.
        AskToCommit,
        /// Shows the whole file, or the changes again.
        WholeFile,
        /// Shows more of the unchanged lines nearest the top of the diff.
        MoreLines,
        /// Shows all of them.
        AllLines,
        NextArea,
        PreviousArea,
        Enter,
        Top,
        Bottom,
        ShowKeys,
    ]
);

pub(in crate::changes) fn bindings() -> Vec<KeyBinding> {
    let panel = Some("Changes && !Editor");
    vec![
        KeyBinding::new("up", Up, panel),
        KeyBinding::new("down", Down, panel),
        KeyBinding::new("k", Up, panel),
        KeyBinding::new("j", Down, panel),
        KeyBinding::new("shift-up", ExtendUp, panel),
        KeyBinding::new("shift-down", ExtendDown, panel),
        KeyBinding::new("[", Older, panel),
        KeyBinding::new("]", Newer, panel),
        KeyBinding::new("n", NextFile, panel),
        KeyBinding::new("p", PreviousFile, panel),
        KeyBinding::new("shift-n", NextComment, panel),
        KeyBinding::new("shift-p", PreviousComment, panel),
        KeyBinding::new("x", ChooseComment, panel),
        KeyBinding::new("b", ShowEverything, panel),
        KeyBinding::new("l", ShowLastTurn, panel),
        KeyBinding::new("u", ShowUncommitted, panel),
        KeyBinding::new("t", ByTurn, panel),
        KeyBinding::new("h", ToggleCommits, panel),
        KeyBinding::new("f", ToggleFiles, panel),
        KeyBinding::new("a", ReferChosen, panel),
        KeyBinding::new("y", CopyHash, panel),
        KeyBinding::new("c", AskToCommit, panel),
        KeyBinding::new("o", WholeFile, panel),
        KeyBinding::new("e", MoreLines, panel),
        KeyBinding::new("shift-e", AllLines, panel),
        KeyBinding::new("tab", NextArea, panel),
        KeyBinding::new("shift-tab", PreviousArea, panel),
        KeyBinding::new("enter", Enter, panel),
        KeyBinding::new("space", PageDown, panel),
        KeyBinding::new("shift-space", PageUp, panel),
        KeyBinding::new("home", Top, panel),
        KeyBinding::new("end", Bottom, panel),
        KeyBinding::new("?", ShowKeys, panel),
    ]
}

/// The keys as the sheet lists them, each key a cap of its own.
fn listed() -> [(&'static str, Vec<String>); 21] {
    let keys = |keys: &[&str]| keys.iter().map(|k| (*k).to_owned()).collect();
    let refer = chasm_editor::by_platform!("⌘", "Ctrl");
    [
        ("Move in the list", keys(&["↑", "↓"])),
        ("Take in more commits", keys(&["⇧↑", "⇧↓"])),
        ("Older, newer commit from anywhere", keys(&["[", "]"])),
        ("Commits, files, diff", keys(&["⇥"])),
        ("Next, previous file", keys(&["N", "P"])),
        ("Next, previous comment", keys(&["⇧N", "⇧P"])),
        ("Everything, last turn, uncommitted", keys(&["B", "L", "U"])),
        ("Group by turn", keys(&["T"])),
        ("Show or hide commits, files", keys(&["H", "F"])),
        (
            "Refer to a commit in the chat",
            vec![format!("{refer} click")],
        ),
        ("Refer to what is selected", keys(&["A"])),
        ("Copy the commit's hash", keys(&["Y"])),
        ("Ask the agent to commit", keys(&["C"])),
        ("Open or close the comment", keys(&["↵"])),
        ("Leave out or include the comment", keys(&["X"])),
        ("Choose who gets the comments", keys(&["S"])),
        (
            "Send the comments",
            keys(&[chasm_editor::by_platform!("⌘↵", "Ctrl+↵")]),
        ),
        ("Open the whole file", keys(&[WHOLE_KEY])),
        (
            "Show more unchanged lines, all of them",
            keys(&[unchanged::MORE_KEY, unchanged::ALL_KEY]),
        ),
        ("Go to a line", vec![chasm_config::display_key("ctrl-g")]),
        ("Back to everything, then close", keys(&["esc"])),
    ]
}

impl ChangesView {
    /// `d`, taking the panel's keys.
    pub(in crate::changes) fn with_keys(&self, d: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        d.on_action(cx.listener(|this, _: &Up, _, cx| this.move_keys(false, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.move_keys(true, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.move_keys(false, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.move_keys(true, true, cx)))
            .on_action(cx.listener(|this, _: &Older, _, cx| this.key_step(true, false, cx)))
            .on_action(cx.listener(|this, _: &Newer, _, cx| this.key_step(false, false, cx)))
            .on_action(cx.listener(|this, _: &NextFile, _, cx| this.step_file(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousFile, _, cx| this.step_file(false, cx)))
            .on_action(cx.listener(|this, _: &NextComment, _, cx| {
                if !this.timeline.keys_open {
                    this.step_comment(true, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &PreviousComment, _, cx| {
                if !this.timeline.keys_open {
                    this.step_comment(false, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ChooseComment, _, cx| {
                if !this.timeline.keys_open {
                    this.choose_marked(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ShowEverything, _, cx| this.key_choose(Row::All, cx)))
            .on_action(cx.listener(|this, _: &ShowLastTurn, _, cx| this.key_choose(Row::Last, cx)))
            .on_action(
                cx.listener(|this, _: &ShowUncommitted, _, cx| this.key_choose(Row::Work, cx)),
            )
            .on_action(cx.listener(|this, _: &ByTurn, _, cx| {
                if this.keys_apply() && this.shown().is_some_and(|s| s.has_turns()) {
                    this.toggle_by_turn(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleCommits, _, cx| {
                if this.keys_apply() {
                    this.toggle_timeline(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleFiles, _, cx| {
                if this.keys_apply() {
                    this.toggle_files(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ReferChosen, window, cx| {
                // It gives the composer the keys. What is typed after
                // selecting code isn't meant for a prompt.
                let in_code = [&this.selection, &this.said.in_diff, &this.said.in_list]
                    .iter()
                    .any(|s| s.focus_handle(cx).is_focused(window));
                if this.keys_apply() && !in_code {
                    this.refer_chosen(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &CopyHash, _, cx| {
                if let Some(Card::Commit { commit, .. }) =
                    this.about_card().filter(|_| this.keys_apply())
                {
                    cx.emit(ChangesEvent::Copy(commit.oid))
                }
            }))
            .on_action(cx.listener(|this, _: &AskToCommit, _, cx| {
                if this.keys_apply() {
                    this.key_commit(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ChooseRecipient, _, cx| {
                if !this.timeline.keys_open {
                    this.choose_recipient(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SendAll, _, cx| {
                if !this.timeline.keys_open {
                    this.send(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &WholeFile, window, cx| this.toggle_whole(window, cx)))
            .on_action(cx.listener(|this, _: &MoreLines, _, cx| this.key_show_more(false, cx)))
            .on_action(cx.listener(|this, _: &AllLines, _, cx| this.key_show_more(true, cx)))
            .on_action(cx.listener(|this, _: &NextArea, _, cx| this.step_area(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousArea, _, cx| this.step_area(false, cx)))
            .on_action(cx.listener(|this, _: &Enter, _, cx| this.enter_area(cx)))
            .on_action(cx.listener(|this, _: &Top, _, cx| this.scroll_to_end(false, cx)))
            .on_action(cx.listener(|this, _: &Bottom, _, cx| this.scroll_to_end(true, cx)))
            .on_action(
                cx.listener(|this, _: &ShowKeys, _, cx| {
                    this.show_keys(!this.timeline.keys_open, cx)
                }),
            )
    }

    /// The keys act on the changes: no file covers them, nor the sheet.
    pub(in crate::changes) fn keys_apply(&self) -> bool {
        self.viewing.is_none() && self.folder.is_none() && !self.timeline.keys_open
    }

    fn key_step(&mut self, older: bool, extend: bool, cx: &mut Context<Self>) {
        if self.keys_apply() {
            self.timeline.keyed = true;
            self.step_commit(older, extend, cx);
        }
    }

    fn key_choose(&mut self, row: Row, cx: &mut Context<Self>) {
        if self.keys_apply() {
            self.timeline.keyed = true;
            // Without a base what is uncommitted is everything.
            let none = self.shown().is_none_or(|s| s.history.base.is_none());
            match row == Row::All && none {
                true => self.set_scope(ChangeScope::Branch {}, cx),
                false => self.choose(row, false, cx),
            }
        }
    }

    /// The areas the keys can be in now.
    fn areas(&self) -> Vec<Area> {
        let files = self.tree_open && !self.files().is_empty();
        let mut areas = vec![Area::Diff];
        if files {
            areas.insert(0, Area::Files);
        }
        if self.timeline_open() {
            areas.insert(0, Area::List);
        }
        areas
    }

    /// The area the keys are in: the one chosen while it shows, else the
    /// diff.
    fn area(&self) -> Area {
        match self.areas().contains(&self.timeline.area) {
            true => self.timeline.area,
            false => Area::Diff,
        }
    }

    /// The keys are on the file marked in the list.
    pub(in crate::changes) fn keys_in_files(&self) -> bool {
        self.timeline.keyed && self.area() == Area::Files
    }

    /// The pointer is used, in the area `area` if one.
    pub(in crate::changes) fn pointed(&mut self, area: Option<Area>) {
        self.timeline.keyed = false;
        if let Some(area) = area {
            self.timeline.area = area;
        }
    }

    fn step_area(&mut self, next: bool, cx: &mut Context<Self>) {
        if !self.keys_apply() {
            return;
        }
        let (areas, area) = (self.areas(), self.area());
        let at = areas.iter().position(|a| *a == area).unwrap_or(0);
        let step = if next { 1 } else { areas.len() - 1 };
        self.timeline.area = areas[(at + step) % areas.len()];
        self.timeline.keyed = true;
        self.timeline.reveal = self.timeline.area == Area::List;
        cx.notify();
    }

    /// Goes on from the commits to their files, and from those to the diff,
    /// where it opens and closes the comment gone to.
    fn enter_area(&mut self, cx: &mut Context<Self>) {
        // No comment shows in a whole file.
        if self.timeline.keys_open || self.whole().is_some() {
            return;
        }
        match self.keys_apply() && self.area() != Area::Diff {
            true => self.step_area(true, cx),
            false => self.open_marked(cx),
        }
    }

    fn move_keys(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        if self.timeline.keys_open {
            return;
        }
        let area = match self.keys_apply() {
            true => self.area(),
            false => Area::Diff,
        };
        match area {
            Area::List => self.key_step(down, extend, cx),
            Area::Files => self.step_file(down, cx),
            Area::Diff => {
                self.pending_scroll += if down { LINES } else { -LINES };
                cx.notify();
            }
        }
    }

    fn step_file(&mut self, next: bool, cx: &mut Context<Self>) {
        if !self.keys_apply() {
            return;
        }
        let order = self.listed_order();
        let at = (self.current()).and_then(|c| order.iter().position(|i| *i == c));
        let to = match (at, next) {
            (None, _) => 0,
            (Some(at), true) => (at + 1).min(order.len().saturating_sub(1)),
            (Some(at), false) => at.saturating_sub(1),
        };
        if let Some(index) = order.get(to).copied() {
            self.timeline.keyed = true;
            self.marked = None;
            self.select(index, cx);
            self.reveal_row(Some(index));
        }
    }

    pub(in crate::changes) fn toggle_files(&mut self, cx: &mut Context<Self>) {
        self.tree_open = !self.tree_open;
        self.release_above();
        cx.notify();
    }

    fn toggle_whole(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewing.is_some() {
            return self.close_whole(window, cx);
        }
        if let Some(index) = self.current().filter(|_| self.keys_apply()) {
            self.open_whole(index, window, cx);
        }
    }

    fn scroll_to_end(&mut self, end: bool, cx: &mut Context<Self>) {
        if self.keys_in_list() {
            let all = self.tray_scroll.max_offset().y;
            return self.scroll_list(if end { all } else { -all }, cx);
        }
        self.went_to = None;
        let list = self.shown_list().clone();
        let item_ix = if end { list.item_count() } else { 0 };
        self.settling = None;
        list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    pub(super) fn show_keys(&mut self, show: bool, cx: &mut Context<Self>) {
        self.timeline.keys_open = show;
        cx.notify();
    }

    /// Takes one step back from what is over or in place of the branch's
    /// changes; false when they show as they are.
    pub(in crate::changes) fn step_back(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.timeline.keys_open {
            self.show_keys(false, cx);
            return true;
        }
        if self.viewing.is_some() && self.behind.as_ref().is_some_and(|b| b.from_diff) {
            self.close_whole(window, cx);
            return true;
        }
        let back = self.steps_back();
        if back {
            self.set_scope(ChangeScope::Branch {}, cx);
        }
        back
    }

    /// The changes shown aren't the whole branch's.
    pub(in crate::changes) fn steps_back(&self) -> bool {
        let whole = *self.scope_picked() == ChangeScope::Branch {}
            || self
                .shown()
                .is_some_and(|s| s.history.base.is_none() && s.span() == Some((0, 0)));
        !whole && self.viewing.is_none() && self.folder.is_none()
    }

    /// The sheet of the panel's keys.
    pub(in crate::changes) fn keys_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.timeline.keys_open {
            return None;
        }
        let cap = |key: String| {
            div()
                .flex_none()
                .min_w(style::height::H18)
                .h(style::height::H18)
                .px(style::space::S5)
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .bg(style::wash())
                .ty(style::ty::CAPTION)
                .text_color(style::text2())
                .child(key)
        };
        let rows = listed().map(|(what, keys)| {
            div()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .h(style::height::H24)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(what),
                )
                .children(keys.into_iter().map(cap))
        });
        Some(
            div()
                .id("changes-keys")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(style::space::S16)
                .bg(style::popup_scrim())
                .on_click(cx.listener(|this, _, _, cx| this.show_keys(false, cx)))
                .child(crate::icons::covers_ink(
                    div()
                        .id("changes-keys-list")
                        .w_full()
                        .max_w(style::r(360.))
                        .max_h_full()
                        .overflow_y_scroll()
                        .px(style::space::S16)
                        .py(style::space::S12)
                        .rounded(style::radius::R10)
                        .border_1()
                        .border_color(style::edge())
                        .bg(style::panel2())
                        .ty(style::ty::LABEL)
                        .text_color(style::text2())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .pb(style::space::S6)
                                .ty(style::ty::UI)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(style::strong())
                                .child("Keys in Changes"),
                        )
                        .children(rows),
                ))
                .into_any_element(),
        )
    }
}
