//! The panel's header: the scope and turn bars and the controls that
//! change what the diff shows.

use super::*;
use crate::prefix::Cmd;
use crate::style::Pressable;

impl ChangesView {
    pub(super) fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .px(style::space::S8)
                .h(style::height::H22)
                .flex()
                .items_center()
                .rounded(style::radius::R4)
                .ty(style::ty::LABEL)
                .text_color(if on { style::strong() } else { style::muted() })
                .when(on, |d| d.bg(style::panel2()))
                .when(!on, |d| d.hover(|d| d.bg(style::hover())).cursor_pointer())
                .child(label)
        };
        let scope = &self.scope;
        let next_scope = self.next_scope();
        let scope_tip = |label, target| {
            let focus = self.focus.clone();
            let editor_focus = self.editor_focus.clone();
            let matches_target = next_scope == target;
            move |window: &mut Window, cx: &mut App| {
                let tab_works = matches_target
                    && focus.contains_focused(window, cx)
                    && !editor_focus.is_focused(window);
                crate::tooltip::keyed(label, tab_works.then_some("⇥"), cx)
            }
        };
        let turns = !self.turns.is_empty();
        let tabs = div()
            .flex()
            .gap(style::space::S2)
            .child(
                tab("changes-branch", "Branch", *scope == ChangeScope::Branch {})
                    .tooltip_beside(scope_tip(
                        "Everything since the base, uncommitted included",
                        ChangeScope::Branch {},
                    ))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_scope(ChangeScope::Branch {}, cx)),
                    ),
            )
            .child(
                tab(
                    "changes-uncommitted",
                    "Uncommitted",
                    *scope == ChangeScope::Uncommitted {},
                )
                .tooltip_beside(scope_tip(
                    "Edits not committed yet",
                    ChangeScope::Uncommitted {},
                ))
                .on_click(
                    cx.listener(|this, _, _, cx| this.set_scope(ChangeScope::Uncommitted {}, cx)),
                ),
            )
            .child(
                tab(
                    "changes-turn",
                    "Turn",
                    matches!(scope, ChangeScope::Turn { .. }),
                )
                .when(!turns, |d| d.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.turn_index().is_none() {
                        this.show_turn(0, cx);
                    }
                })),
            );
        let icon_button = |id: &'static str, glyph, tip: SharedString, cmd: Option<Cmd>| {
            let focus = self.focus.clone();
            let editor_focus = self.editor_focus.clone();
            div()
                .id(id)
                .flex_none()
                .size(style::height::H26)
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R6)
                .cursor_pointer()
                .tinted()
                .tooltip_beside(move |window, cx| {
                    let key = cmd
                        .and_then(|cmd| crate::keymap::shortcut(cmd, cx))
                        .or_else(|| {
                            (cmd == Some(Cmd::ToggleChanges)
                                && focus.contains_focused(window, cx)
                                && !editor_focus.is_focused(window))
                            .then(|| "esc".to_owned())
                        });
                    crate::tooltip::keyed(tip.clone(), key, cx)
                })
                .child(crate::icons::icon(glyph, style::icon::I13).text_color(style::muted()))
        };
        let max = self.maximised;
        let maximise = icon_button(
            "changes-maximise",
            if max {
                crate::icons::Icon::Restore
            } else {
                crate::icons::Icon::Maximise
            },
            if max {
                "Back beside the chat"
            } else {
                "Maximise over the chat"
            }
            .into(),
            Some(Cmd::MaximiseChanges),
        )
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ChangesEvent::Maximise(!max))));
        let reload = icon_button(
            "changes-reload",
            crate::icons::Icon::Refresh,
            "Refresh".into(),
            None,
        )
        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
        let close = icon_button(
            "changes-close",
            crate::icons::Icon::X,
            "Close".into(),
            Some(Cmd::ToggleChanges),
        )
        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChangesEvent::Close)));
        div()
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .px(style::space::S12)
            .py(style::space::S8)
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .when(!self.narrow(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                // Gives way before the tabs.
                                .flex_shrink(100.)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .ty(style::ty::UI)
                                .text_color(style::strong())
                                .child("Changes"),
                        )
                    })
                    // A folder has no scopes to choose or changes to read.
                    // The tabs are cut before the buttons at the end are
                    // pushed out of the panel.
                    .when(self.folder.is_none(), |d| {
                        d.child(tabs.min_w_0().overflow_hidden())
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(style::space::S2)
                            .child(maximise)
                            .when(self.folder.is_none(), |d| d.child(reload))
                            .child(close),
                    ),
            )
            .children(self.turn_bar(cx))
            .into_any_element()
    }

    /// The turn shown and the steps to the ones before and after it.
    pub(super) fn turn_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.turn_index()?;
        let n = self.turns.len();
        let step = |id: &'static str, label: &'static str, to: Option<usize>| {
            div()
                .id(id)
                .px(style::space::S6)
                .ty(style::ty::UI)
                .text_color(if to.is_some() {
                    style::text()
                } else {
                    style::faint()
                })
                .when(to.is_some(), |d| {
                    d.cursor_pointer().hover(|d| d.text_color(style::strong()))
                })
                .child(label)
        };
        let older = (at + 1 < n).then_some(at + 1);
        let newer = at.checked_sub(1);
        let turn = &self.turns[at];
        Some(
            div()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .ty(style::ty::LABEL)
                .text_color(style::muted())
                .child(step("changes-older", "‹", older).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(i) = older {
                            this.show_turn(i, cx)
                        }
                    },
                )))
                .child(format!("Turn {} of {n}", n - at))
                .child(step("changes-newer", "›", newer).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(i) = newer {
                            this.show_turn(i, cx)
                        }
                    },
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(style::text2())
                        .child(format!("“{}”", turn.title)),
                )
                .into_any_element(),
        )
    }

    /// What the diff shows, then how: the files and their counts, which
    /// fold the tree, then one file or all of them.
    pub(super) fn controls(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Listing::Ready(changes) = &self.listing else {
            return None;
        };
        if changes.files.is_empty() || changes.unavailable.is_some() {
            return None;
        }
        let shown: Vec<&ChangedFile> = (changes.files.iter())
            .filter(|f| !(self.hide_tests && review::is_test(&f.path)))
            .collect();
        let (added, deleted) = (shown.iter())
            .filter_map(|f| f.lines)
            .fold((0, 0), |(a, d), (x, y)| (a + x, d + y));
        let mut summary = match shown.len() < changes.files.len() {
            true => format!(
                "{} of {}",
                shown.len(),
                plural(changes.files.len(), "file", "files")
            ),
            false => plural(changes.files.len(), "file", "files"),
        };
        if changes.omitted > 0 {
            summary.push_str(&format!(", {} more", changes.omitted));
        }
        if changes.live {
            summary.push_str(" · up to now");
        }
        let open = self.tree_open;
        let sum = div()
            .id("changes-summary")
            .flex_1()
            .min_w_0()
            .h(style::height::H26)
            .ml(-style::space::S6)
            .px(style::space::S6)
            .flex()
            .items_center()
            .gap(style::space::S6)
            .rounded(style::radius::R6)
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .tinted_to(style::text())
            .tooltip_beside(move |_, cx| {
                crate::tooltip::text(
                    if open {
                        "Hide the file list"
                    } else {
                        "Show the file list"
                    },
                    cx,
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.tree_open = !this.tree_open;
                cx.notify();
            }))
            .child(
                crate::icons::icon(
                    if open {
                        crate::icons::Icon::ChevronDown
                    } else {
                        crate::icons::Icon::ChevronRight
                    },
                    style::icon::I11,
                )
                .text_color(style::faint()),
            )
            .child(summary)
            .when(!self.narrow(), |d| d.child(counts((added, deleted))));
        let all = self.all_files;
        let seg = |id: &'static str, glyph, on: bool, tip: &'static str| {
            div()
                .id(id)
                .w(style::r(24.))
                .h(style::height::H20)
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R5)
                .when(on, |d| d.bg(style::sel()))
                .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(style::hover())))
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
                .child(
                    crate::icons::icon(glyph, style::icon::I13).text_color(if on {
                        style::text()
                    } else {
                        style::muted()
                    }),
                )
        };
        let segmented = div()
            .flex()
            .flex_none()
            .p(style::space::S2)
            .gap(style::space::S2)
            .mr(style::space::S4)
            .rounded(style::radius::R7)
            .bg(style::bg())
            .border_1()
            .border_color(style::border())
            .child(
                seg(
                    "changes-one",
                    crate::icons::Icon::File,
                    !all,
                    "One file at a time",
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_all_files(false, cx))),
            )
            .child(
                seg(
                    "changes-all",
                    crate::icons::Icon::FilesAll,
                    all,
                    "All files in one scroll",
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_all_files(true, cx))),
            );
        let fits = self.split_fits(self.ch);
        let split_tip = match (fits, self.split_on, self.maximised) {
            (true, true, _) => "Show the diff stacked",
            (true, false, _) => "Show the diff side by side",
            (false, _, true) => "Side by side needs a wider window",
            (false, _, false) => "Side by side needs more room: maximise the panel",
        };
        let split = control(
            "changes-split",
            crate::icons::Icon::SideBySide,
            self.split_on,
            fits,
            split_tip,
        )
        .when(fits, |d| {
            d.on_click(cx.listener(|this, _, _, cx| {
                this.set_split(!this.split_on, cx);
            }))
        });
        let wrap_on = self.wrap_on;
        let wrap_tip = match (self.split_on, wrap_on) {
            (true, _) => "Side by side always wraps long lines",
            (false, true) => "Scroll long lines",
            (false, false) => "Wrap long lines",
        };
        let wrap = control(
            "changes-wrap",
            crate::icons::Icon::Wrap,
            wrap_on,
            !self.split_on,
            wrap_tip,
        )
        .when(!self.split_on, |d| {
            d.on_click(cx.listener(move |this, _, _, cx| {
                this.set_wrap(!wrap_on, cx);
            }))
        });
        let ignore = self.ignore_whitespace;
        let whitespace = control(
            "changes-whitespace",
            crate::icons::Icon::Pilcrow,
            ignore,
            true,
            if ignore {
                "Show whitespace changes"
            } else {
                "Hide whitespace changes"
            },
        )
        .on_click(cx.listener(move |this, _, _, cx| this.set_whitespace(!ignore, cx)));
        let tests = self.tests();
        let hide = self.hide_tests;
        let flask = (tests > 0).then(|| {
            let tip = match hide {
                true => format!("Show {} hidden", plural(tests, "test file", "test files")),
                false => format!("Hide {}", plural(tests, "test file", "test files")),
            };
            control("changes-tests", crate::icons::Icon::Flask, hide, true, tip)
                .when(hide, |d| {
                    d.w_auto().px(style::space::S6).gap(style::space::S2).child(
                        div()
                            .ty(style::ty::MICRO.mono())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tests.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_tests(!hide, cx)))
        });
        Some(
            div()
                .flex_none()
                .h(style::r(34.))
                .flex()
                .items_center()
                .gap(style::space::S2)
                .pl(style::space::S14)
                .pr(style::space::S8)
                .border_b_1()
                .border_color(style::border())
                .child(sum)
                .child(segmented)
                .child(split)
                .child(wrap)
                .child(whitespace)
                .children(flask)
                .into_any_element(),
        )
    }
}
