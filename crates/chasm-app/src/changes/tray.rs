//! The tray under the diff: the comments and review threads waiting to be
//! sent, who gets them and the send button.

use crate::review_failure;
use crate::sheet::Check;
use crate::sidebar::now_ms;
use crate::style::Pressable;
use chasm_protocol::PullReview;
use gpui::{Div, Stateful};

use super::sent::Tag;
use super::thread_cards::{ago, faint_note, has_news, new_mark};
use super::threads::{At, Thread, was_sent};
use super::*;

/// A row of the tray's list, which goes to what it is of when clicked.
fn listed(d: Div, id: SharedString) -> Stateful<Div> {
    d.id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S8)
        .h(style::height::H26)
        .px(style::space::S12)
        .cursor_pointer()
        .hover(|d| d.bg(style::hover()))
        .ty(style::ty::LABEL)
}

/// Whether the row at `at` was laid out more than `pages` of the list away
/// from what shows of it.
fn far(list: &gpui::ScrollHandle, at: usize, pages: f32) -> bool {
    let shown = list.bounds();
    let room = shown.size.height * pages;
    list.bounds_for_item(at).is_some_and(|row| {
        let (top, bottom) = (row.top() + list.offset().y, row.bottom() + list.offset().y);
        bottom < shown.top() - room || top > shown.bottom() + room
    })
}

/// How high a row of the list is: of two lines where it is `narrow`.
fn row_height(narrow: bool) -> gpui::Rems {
    match narrow {
        true => style::r(44.),
        false => style::height::H26,
    }
}

/// `row` with its box, the `place` a comment is on, `who` wrote it, what it
/// says and what is told of it. A narrow one has what it says in a line of its
/// own.
fn row_of(
    row: Stateful<Div>,
    narrow: bool,
    check: Option<Stateful<Div>>,
    (place, who): (Stateful<Div>, Option<Div>),
    says: Div,
    told: Vec<AnyElement>,
) -> Stateful<Div> {
    if !narrow {
        let row = row.children(check).child(place).children(who);
        return row.child(says).children(told);
    }
    let line = || {
        div()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::r(18.))
    };
    let first = line()
        // Its file's name gives way before who wrote it.
        .child(place.flex_shrink(1.).min_w_0())
        .child({
            let cell = div().flex_1().min_w_0().flex();
            match who {
                Some(who) => cell.min_w(style::r(64.)).child(who),
                None => cell,
            }
        })
        .children(told);
    row.h(row_height(true))
        .items_start()
        .pt(style::space::S4)
        .children(check.map(|check| line().flex_none().child(check)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(first)
                .child(line().child(says)),
        )
}

/// Why a comment's lines aren't in the diff now.
fn away_tag(why: &'static str) -> Div {
    div()
        .flex_none()
        .ty(style::ty::CAPTION)
        .text_color(style::wait())
        .child(why)
}

/// The file and lines a comment is on. In a `narrow` row removed ones have the
/// diff's mark.
fn goes_to(path: &str, range: Option<&str>, narrow: bool) -> Div {
    // What tells of the side gives way first, then the file's name; the
    // lines' numbers never do.
    let (lines, side_says) = match range.map(|r| r.split_once(' ').unwrap_or((r, ""))) {
        Some((lines, side)) => (format!(":{lines}"), side),
        None => (String::new(), ""),
    };
    let cut = |text: String| div().min_w_0().truncate().child(text);
    let mut side = cut(format!("\u{a0}{side_says}"));
    side.style().flex_shrink = Some(1000.);
    let short = match side_says {
        "(removed)" if narrow => Some("-"),
        "(old file)" if narrow => Some("old"),
        _ => None,
    };
    let removed = short == Some("-");
    let lines = match short {
        Some(short) => format!("{lines}\u{a0}{short}"),
        None => lines,
    };
    let color = match removed {
        true => style::fail(),
        false => style::accent(),
    };
    div()
        .flex()
        .min_w_0()
        .whitespace_nowrap()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::accent())
        .child(cut(one_line(basename(path)).into_owned()))
        .child(div().flex_none().text_color(color).child(lines))
        .when(short.is_none() && !side_says.is_empty(), |d| d.child(side))
}

/// The one-line text of a comment, clipped to its row.
fn summary(text: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

/// `n` of `total` things: some are on, or all, or none.
fn some_of(n: usize, total: usize) -> Check {
    match n {
        0 => Check::Off,
        n if n == total => Check::On,
        _ => Check::Some,
    }
}

/// `7`, or `5 of 7`.
fn part_of(n: usize, total: usize) -> String {
    match some_of(n, total) {
        Check::Some => format!("{n} of {total}"),
        _ => total.to_string(),
    }
}

fn out_of_view(away: usize) -> String {
    format!("{away} out of view")
}

/// A comment the diff doesn't show: the row that lists it, and what it is
/// and why not.
struct Away {
    of: Marked,
    says: String,
}

/// How many of them the note's tooltip names.
const NAMED: usize = 6;

/// Who wrote what a row is of. In a narrow row it gives way, so that what
/// became of the comment is whole.
fn who(name: &str, narrow: bool) -> Div {
    div()
        .min_w_0()
        .when(!narrow, |d| d.max_w(relative(0.25)))
        .truncate()
        .text_color(style::text())
        .child(one_line(name).into_owned())
}

fn remove_glyph() -> impl IntoElement {
    crate::icons::icon(crate::icons::Icon::X, style::icon::I11).text_color(style::faint())
}

impl ChangesView {
    /// The comments, folded to one row: they are on their lines already.
    /// Open, it lists them, with those the diff doesn't show now; a
    /// comment being written whose lines are out of view is always
    /// listed, so it can't be lost.
    pub(super) fn tray(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.tray_height.set(px(0.));
        let pending = self.pending();
        let draft_away = self.draft_listed().map(|d| (d, self.draft_away(d)));
        let threads = self.threads();
        let status = (self.told_review()).and_then(|review| self.review_status(review, cx));
        let listed = pending.len() + threads.len();
        let (told, failed) = (self.told(cx), self.failed_tag());
        let says = told.is_some() || failed.is_some();
        let boxed = self.draft_boxed.then(|| self.draft_card(None, cx));
        if listed == 0 && draft_away.is_none() && boxed.is_none() && !says && status.is_none() {
            return None;
        }
        let mut list = div()
            .id("changes-comments")
            .flex()
            .flex_col()
            .max_h(window.viewport_size().height / 3.)
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.tray_scroll)
            .pt(style::space::S6)
            .pb(style::space::S4)
            .border_b_1()
            .border_color(style::border());
        if let Some((drafting, why)) = draft_away {
            list = list.child(self.unfinished_entry(drafting, why, cx));
        }
        let mut skipped = Vec::new();
        if self.tray_open {
            let jump = self.tray_jumps.take();
            let whole = jump.is_some();
            if let Some(at) = jump {
                // The list may get higher now, and scrolls as high as it was.
                let (scroll, view) = (self.tray_scroll.clone(), cx.entity_id());
                window.on_next_frame(move |_, cx| {
                    scroll.scroll_to_item(at);
                    cx.notify(view);
                });
            }
            let above = usize::from(self.draft_listed().is_some());
            for (at, of) in self.comments_in_order().into_iter().enumerate() {
                let open = matches!(of, Listed::Thread(thread) if self.listed_open(thread));
                if !whole && !open && far(&self.tray_scroll, above + at, 1.) {
                    skipped.push(above + at);
                    let height = row_height(self.narrow_rows());
                    list = list.child(div().flex_none().h(height));
                    continue;
                }
                list = match of {
                    Listed::Thread(thread) if self.thread_at(thread) == At::Away => {
                        list.child(self.away_entry(thread, cx))
                    }
                    Listed::Thread(thread) => list.child(self.thread_entry(thread, cx)),
                    Listed::Own(comment) => list.child(self.comment_entry(comment, cx)),
                };
            }
        }
        let n = self.going_out();
        let away = self.away_ones();
        let toggle = (listed > 0).then(|| match self.chooses() {
            false => self.toggle(pending.len(), &away, cx),
            true => self.groups(&away, cx),
        });
        let outcome = match told {
            Some((says, done)) => Some(
                div()
                    .flex_1()
                    .min_w_0()
                    .map(|d| match listed {
                        0 => d.overflow_hidden().whitespace_nowrap().text_ellipsis(),
                        _ => d.whitespace_normal(),
                    })
                    .ty(style::ty::LABEL)
                    .text_color(if done { style::muted() } else { style::fail() })
                    .child(says)
                    .into_any_element(),
            ),
            None => failed.map(|tag| {
                self.tag_line("changes-not-sent", tag, style::ty::LABEL, cx)
                    .text_color(style::fail())
                    .into_any_element()
            }),
        };
        // Beside the count it would be cut short.
        let (above, beside) = match listed {
            0 => (None, outcome),
            _ => (outcome, None),
        };
        // The chat's title has a line of its own, so neither it nor what
        // the button does is cut short beside the count. It stays while
        // nothing is chosen, so nothing moves as boxes are clicked.
        let to = (listed > 0).then(|| {
            self.keep_keys(div())
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .h(style::r(40.))
                .pb(style::space::S6)
                .pl(style::space::S6)
                .pr(style::space::S10)
                .child(self.recipient_line(cx).unwrap_or_else(|| div().flex_1()))
                .child(self.send_button(n, cx))
        });
        let height = self.tray_height.clone();
        Some(
            div()
                .on_children_prepainted(move |children, _, _| {
                    let ends = children.first().zip(children.last());
                    height.set(ends.map_or(px(0.), |(a, b)| b.bottom() - a.top()));
                })
                .flex()
                .flex_col()
                .min_h_0()
                .border_t_1()
                .border_color(style::border())
                .children(status)
                .children(boxed)
                .when(self.tray_open && listed > 0 || draft_away.is_some(), |d| {
                    let list = selectable::layer(&self.said.in_list, cx)
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .child(list);
                    d.child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .min_h_0()
                            .child(list)
                            .child(chasm_ui::scroll_edges::scroll_edges(
                                "changes-comments-edges",
                                &self.tray_scroll,
                            ))
                            .child(self.fill_skipped(skipped, cx)),
                    )
                })
                .children(above.map(|outcome| {
                    div()
                        .flex()
                        .px(style::space::S12)
                        .pt(style::space::S8)
                        .child(outcome)
                }))
                .when(toggle.is_some() || beside.is_some(), |d| {
                    d.child(
                        self.keep_keys(div())
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(style::space::S8)
                            .h(style::r(if listed > 0 { 36. } else { 42. }))
                            .pl(style::space::S6)
                            .pr(style::space::S10)
                            .children(toggle)
                            .children(beside.map(|b| div().flex_1().min_w_0().flex().child(b))),
                    )
                })
                .children(to)
                .into_any_element(),
        )
    }

    /// How high it is, as laid out last.
    pub fn tray_height(&self) -> Pixels {
        self.tray_height.get()
    }

    /// The checked comments of the user's the diff doesn't show, and the
    /// checked threads of files it leaves out.
    fn away_ones(&self) -> Vec<Away> {
        let hidden = |path: &str| self.hide_tests && review::is_test(path);
        let says = |path: &str, range: Option<&str>, why: &str| {
            let name = one_line(basename(path));
            match range {
                Some(range) => format!("{name}:{range}: {why}"),
                None => format!("{name}: {why}"),
            }
        };
        let away = self.comments_in_order().into_iter().filter_map(|of| {
            let (path, range, why) = match of {
                Listed::Own(c) if self.chooses() && c.left_out => return None,
                Listed::Own(c) => {
                    let why = match self.comment_away(c)? {
                        _ if hidden(&c.path) => "test files are hidden",
                        "outdated" => "its lines have changed",
                        _ => "this view hasn’t its lines",
                    };
                    (c.path.as_str(), Some(c.anchor.range.clone()), why)
                }
                Listed::Thread(t) if t.told.checked && self.thread_hidden(t) => {
                    let why = "test files are hidden";
                    (self.thread_path(t), self.range_of(t), why)
                }
                Listed::Thread(_) => return None,
            };
            Some(Away {
                of: of.marked(),
                says: says(path, range.as_deref(), why),
            })
        });
        away.collect()
    }

    /// How many comments the diff doesn't show, beside the count of all. A
    /// click lists them, from the first.
    fn away_note(&self, away: &[Away], cx: &mut Context<Self>) -> Stateful<Div> {
        let mut tip: Vec<_> = away.iter().take(NAMED).map(|a| a.says.clone()).collect();
        if away.len() > NAMED {
            tip.push(format!("and {} more", away.len() - NAMED));
        }
        tip.push("Click to see in the list".to_owned());
        let tip = SharedString::from(tip.join("\n"));
        let first = away.first().map(|a| a.of);
        self.keep_keys(div())
            .id("changes-away")
            .relative()
            .flex_none()
            .cursor_pointer()
            .text_color(style::wait())
            .hover(|d| d.underline())
            .children(crate::dev_control::maybe_target(|| "changes-away"))
            .child(
                div()
                    .child(out_of_view(away.len()))
                    .beside(style::ty::CAPTION, style::ty::LABEL),
            )
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.tray_open = true;
                if let Some(first) = first {
                    this.show_listed(first);
                }
                cx.notify();
            }))
    }

    /// The comment being written, if it is listed: neither is it drawn under
    /// its lines nor is its box over the list.
    fn draft_listed(&self) -> Option<&Drafting> {
        let drawn = self.items.iter().any(|i| matches!(i, Item::Draft(_)));
        (self.drafting.as_ref()).filter(|_| !drawn && !self.draft_boxed)
    }

    /// Draws the list again if one of the rows `skipped` came into view, as
    /// when one above them closed.
    fn fill_skipped(&self, skipped: Vec<usize>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (scroll, view) = (self.tray_scroll.clone(), cx.entity_id());
        let fill = move |window: &mut Window| {
            if skipped.iter().any(|at| !far(&scroll, *at, 0.)) {
                window.on_next_frame(move |_, cx| cx.notify(view));
            }
        };
        gpui::canvas(move |_, window, _| fill(window), |_, _, _, _| {})
            .absolute()
            .size_0()
    }

    /// Which row of the list the comment `of` is.
    fn listed_at(&self, of: Marked) -> Option<usize> {
        let order = self.comments_in_order();
        let at = (order.iter()).position(|other| other.marked() == of)?;
        Some(at + usize::from(self.draft_listed().is_some()))
    }

    /// The row of the thread `key` begins in what shows of the list.
    pub(super) fn listed_in_view(&self, key: u64) -> bool {
        let list = &self.tray_scroll;
        let row = (self.listed_at(Marked::Thread(key))).and_then(|at| list.bounds_for_item(at));
        row.is_some_and(|row| row.top() + list.offset().y >= list.bounds().top())
    }

    /// Scrolls the list to the comment `of`, whole or from its top.
    pub(super) fn show_listed(&self, of: Marked) {
        if let Some(at) = self.listed_at(of) {
            self.tray_jumps.set(Some(at));
            self.tray_scroll.scroll_to_item(at);
        }
    }

    /// The row of the comment being written when its lines are out of
    /// view: where it goes, what it says so far and a way to discard it.
    fn unfinished_entry(
        &self,
        drafting: &Drafting,
        why: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let text = self.editor.read(cx).text();
        let text = match text.trim() {
            "" => "Unfinished comment".to_owned(),
            text => format!("Unfinished comment: {}", text.replace('\n', " ")),
        };
        listed(self.keep_keys(div()), "changes-unfinished".into())
            .child(
                div()
                    .id("changes-go-draft")
                    .flex_none()
                    .max_w(relative(0.4))
                    .flex()
                    .child(goes_to(
                        &drafting.path,
                        Some(&drafting.anchor.range),
                        self.narrow_rows(),
                    ))
                    .tooltip_beside(|_, cx| crate::tooltip::text("Go to it", cx)),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.go_to_draft(cx);
                window.focus(&this.editor_focus, cx);
            }))
            .child(summary(text).italic().text_color(style::muted()))
            .children(why.map(away_tag))
            .child(
                div()
                    .id("changes-drop-draft")
                    .flex_none()
                    .cursor_pointer()
                    .tooltip_beside(|_, cx| crate::tooltip::text("Discard it", cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.cancel_comment(window, cx)
                    }))
                    .child(remove_glyph()),
            )
    }

    /// The row of a pending comment in the open list: where it goes, what
    /// it says and a way to remove it.
    fn comment_entry(&self, comment: &Comment, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = comment.id;
        let title = comment.place();
        let checked = !comment.left_out;
        let narrow = self.narrow_rows();
        let row = listed(self.keep_keys(div()), format!("changes-listed-{id}").into());
        let row = self
            .with_own_menu(row, comment, cx)
            .on_click(cx.listener(move |this, _, _, cx| this.go_to_listed(Marked::Own(id), cx)));
        let check = self.chooses().then(|| {
            let tip = if checked { "Leave out" } else { "Include" };
            self.choice(
                format!("tray-check-own-{id}"),
                Marked::Own(id),
                checked,
                tip,
                cx,
            )
        });
        let place = div()
            .id(("changes-go", id as usize))
            .flex_none()
            .max_w(relative(if narrow { 0.5 } else { 0.4 }))
            .flex()
            .child(goes_to(&comment.path, Some(&comment.anchor.range), narrow))
            .tooltip_beside(move |_, cx| crate::tooltip::text(title.clone(), cx));
        let author = (!self.threads().is_empty()).then(|| who("you", narrow));
        let says = summary(comment.text.replace('\n', " ")).text_color(style::text());
        let remove = div()
            .id(("changes-unlist", id as usize))
            .cursor_pointer()
            .tooltip_beside(|_, cx| crate::tooltip::text("Remove", cx))
            // What goes isn't made the one the keys act on.
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press_apart))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.remove_comment(id, cx)
            }))
            .child(remove_glyph());
        let away = self.comment_away(comment).map(away_tag);
        let told = (away.map(IntoElement::into_any_element).into_iter())
            .chain([remove.into_any_element()])
            .collect();
        row_of(row, narrow, check, (place, author), says, told)
    }

    /// That the threads are being read for the first time, or why they
    /// couldn't be, or not even looked for.
    pub(super) fn review_status(
        &self,
        review: &PullReview,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let cut_off = (self.threads.lease.is_some())
            .then(|| review_failure::cut_off(self.hub.read(cx), cx))
            .flatten();
        let first = review.at.is_none() && review.failure.is_none() && review.pull.is_some();
        if review.reading && first && cut_off.is_none() {
            return Some(
                div()
                    .flex()
                    .items_center()
                    .h(style::r(42.))
                    .px(style::space::S12)
                    .ty(style::ty::LABEL)
                    .child(crate::chat::ui::shimmer("Reading the review comments…"))
                    .into_any_element(),
            );
        }
        let old = review.at.is_some() && review.pull.is_some();
        let (says, rest) = match (&cut_off, &review.failure) {
            (Some(why), _) if old => (review_failure::aging_for(why), None),
            (Some(why), failure) if first || failure.is_some() => {
                (review_failure::told(review, why), None)
            }
            (None, Some(failure)) => {
                let machine = review_failure::machine(self.hub.read(cx).host(), cx);
                match old {
                    true => review_failure::aging(failure, machine.as_deref()),
                    false => (
                        review_failure::in_full(review, failure, machine.as_deref()),
                        None,
                    ),
                }
            }
            _ => return None,
        };
        let mut look = style::review_markup(chasm_ui::theme::zoom(cx));
        look.strong_color = Some(style::text().into());
        look.web_link = self.web_links.clone();
        let again = !review.reading && cut_off.is_none();
        let host = review.pull.as_ref().map(|pull| pull.host.as_str());
        let sign_in = (review.failure.as_ref().filter(|_| cut_off.is_none()))
            .and_then(|failure| review_failure::sign_in(failure, host))
            .zip(self.worktree.clone());
        // It reads them again too.
        let button = match sign_in {
            Some((command, worktree)) => {
                let tip = SharedString::from(format!("Runs {command} in a terminal"));
                crate::chat::ui::button(
                    "changes-review-sign-in",
                    "Sign in",
                    crate::chat::ui::Tone::Secondary,
                    again,
                )
                .relative()
                .children(crate::dev_control::maybe_target(
                    || "changes-review-sign-in",
                ))
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                .when(again, |b| {
                    b.on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ChangesEvent::SignIn(worktree.clone(), command.clone()))
                    }))
                })
            }
            None => crate::chat::ui::button(
                "changes-review-again",
                match review.reading && cut_off.is_none() {
                    true => "Reading…",
                    false => "Try again",
                },
                crate::chat::ui::Tone::Secondary,
                again,
            )
            .relative()
            .children(crate::dev_control::maybe_target(|| "changes-review-again"))
            .when(again, |b| {
                b.on_click(cx.listener(|this, _, _, cx| this.read_review(cx)))
            }),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(style::space::S10)
                .px(style::space::S12)
                .py(style::space::S8)
                .child(
                    div()
                        .id("changes-review-old")
                        .flex_1()
                        .min_w_0()
                        .child(chasm_markup_view::render(
                            &says,
                            &look,
                            "changes-review-failure",
                            None,
                        ))
                        .when_some(rest, |d, rest| {
                            let rest = SharedString::from(rest);
                            d.tooltip_beside(move |_, cx| crate::tooltip::text(rest.clone(), cx))
                        }),
                )
                .child(button)
                .into_any_element(),
        )
    }

    /// The row of a thread whose file isn't in the changes. No card in the
    /// diff has it, so it opens under its row, which has the mark of the one
    /// the keys act on.
    fn away_entry(&self, thread: &Thread, cx: &mut Context<Self>) -> Div {
        let open = self.listed_open(thread);
        let marked = self.marked == Some(Marked::Thread(thread.key));
        div()
            .flex_none()
            .relative()
            .child(self.thread_entry(thread, cx))
            .children(open.then(|| self.thread_listed(thread, cx)))
            .children(marked.then(|| {
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .bg(marked_edge())
            }))
    }

    /// The row of a review thread in the open list: whether it goes, where
    /// it is, who wrote it and what.
    fn thread_entry(&self, thread: &Thread, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = thread.key;
        let first = thread.told.comments.first();
        let narrow = self.narrow_rows();
        let away = self.thread_at(thread) == At::Away;
        // That its line changed says less than that its file isn't here.
        let mut tag = (self.thread_tag(thread)).filter(|tag| !away || tag.short.is_some());
        // A narrow row has room for one of them.
        if let Some(tag) = tag.as_mut().filter(|_| away && !narrow) {
            tag.before = format!("not changed here, {}", tag.before);
            tag.short = (tag.short.take()).map(|short| format!("not changed here, {short}"));
        }
        let tag = tag.or_else(|| away.then(|| Tag::plain("not changed here")));
        // Whether it goes or not, so that nothing moves as that changes.
        let tag = tag.or_else(|| {
            self.thread_changed(thread)
                .then(|| Tag::plain(if narrow { "changed" } else { "line changed" }))
        });
        let range = self.range_of(thread);
        let path = one_line(self.thread_path(thread)).into_owned();
        let path = match &range {
            Some(range) => format!("{path}:{range}"),
            None => path,
        };
        let id = format!("changes-thread-listed-{key}").into();
        let row = self.with_menu(listed(self.keep_keys(div()), id), thread, 0, true, cx);
        let row = row
            .relative()
            .debug_selector(|| format!("tray-row-{key}"))
            .children(crate::dev_control::maybe_target(|| {
                format!("tray-go-{key}")
            }))
            .on_click(
                cx.listener(move |this, _, _, cx| this.go_to_listed(Marked::Thread(key), cx)),
            );
        let place = div()
            .id(("changes-go-thread", key as usize))
            .flex_none()
            .max_w(relative(if narrow { 0.5 } else { 0.4 }))
            .flex()
            .child(goes_to(self.thread_path(thread), range.as_deref(), narrow))
            .tooltip_beside(move |_, cx| crate::tooltip::text(path.clone(), cx));
        let author = first.map(|c| {
            let name = match c.mine {
                true => "you",
                false => super::cited::author(c),
            };
            who(name, narrow)
        });
        let bot = first.is_some_and(|c| c.bot);
        // Open, all it says is under the row.
        let says = match first.filter(|_| self.listed_open(thread)) {
            Some(c) => summary(ago(c.created_ms, now_ms())).text_color(style::faint()),
            None => summary(thread.summary.to_string()).text_color(style::text2()),
        };
        let hidden = self.thread_hidden(thread);
        let tag = tag.filter(|_| !hidden || self.thread_tag(thread).is_some());
        let mut told = Vec::new();
        if has_news(thread) {
            told.push(new_mark("new", style::ty::LABEL).into_any_element());
        }
        if let Some(tag) = tag {
            let tag = self.tag_line(format!("tray-tag-{key}"), tag, style::ty::LABEL, cx);
            told.push(tag.flex_none().into_any_element());
        }
        if hidden {
            told.push(away_tag("not in this view").into_any_element());
        }
        let check = self.thread_choice("tray-check", thread, cx);
        let author = author.map(|author| match bot {
            true => div()
                .min_w_0()
                .when(!narrow, |d| d.flex_none().max_w(relative(0.3)))
                .flex()
                .gap(style::space::S8)
                .child(author.max_w_full())
                .child(faint_note("bot", style::ty::LABEL)),
            false => author,
        });
        row_of(row, narrow, Some(check), (place, author), says, told)
    }

    /// What opens and closes the list.
    fn lister(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let tip = match self.tray_open {
            true => "Hide the comments",
            false => "List the comments",
        };
        self.chooser("changes-tray".into(), tip, cx, |this, _, cx| {
            this.tray_open = !this.tray_open;
            cx.notify();
        })
    }

    /// A box for all of a kind, with what it `says` of them in the room of the
    /// `widest` it can say, so that what is after it doesn't move.
    fn group(
        &self,
        id: &'static str,
        check: Check,
        (says, widest): (String, String),
        tip: String,
        cx: &mut Context<Self>,
        choose: fn(&mut Self, &mut Context<Self>),
    ) -> Stateful<Div> {
        self.chooser(id.into(), tip, cx, move |this, _, cx| choose(this, cx))
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::height::H26)
            .hover(|d| d.text_color(style::text()))
            .debug_selector(|| id.to_owned())
            .child(
                crate::sheet::check_box(check)
                    .relative()
                    .children(crate::dev_control::maybe_target(|| format!("{id}-box"))),
            )
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .child(div().invisible().truncate().child(widest))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .truncate()
                            .child(says),
                    ),
            )
    }

    /// The pull request's threads and the user's own comments, each with a
    /// box for all of them, beside what opens the list. It says how many of
    /// the user's are `away`, out of view, while the list is closed.
    fn groups(&self, away: &[Away], cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.tray_open;
        let total = self.threads().len();
        let n = self.checked_threads().count();
        let number = (self.review().and_then(|r| r.pull.as_ref())).map_or(0, |pull| pull.number);
        let own = self.pending().len();
        let own_n = self.checked_comments().count();
        let next = self.next_threads();
        let some_sent = self.threads().iter().any(|t| was_sent(&t.told));
        // Some went that can't be called sent.
        let unsent = self.threads().iter().any(|t| {
            (self.went_as(&t.told.state)).is_some_and(|word| !matches!(word, "sent" | "in a draft"))
        });
        let news = self.checked_threads().filter(|t| has_news(t)).count();
        let settled = self.settled();
        // The narrowest list needs all the room there is, and what says that
        // all went stands beside its box.
        let tight = self.narrow_rows() || settled.is_some();
        let label = |n: usize, total: usize, what: &str| {
            let says = format!("{}{what}", part_of(n, total));
            let widest = match tight || total < 2 {
                true => says.clone(),
                false => format!("{total} of {total}{what}"),
            };
            (says, widest)
        };
        let away = (!away.is_empty() && !open).then_some(away);
        let from = format!(" from #{number}");
        // The narrowest has no room for that too.
        let small = self.width > px(0.) && self.width < style::r(360.).to_pixels(self.rem);
        let cut = away.is_some() && small;
        // The number of the pull request is never cut: that of all gives way.
        let short = small && total >= 10 && some_of(n, total) == Check::Some;
        let theirs = match (cut, short) {
            (false, true) => (format!("{n}{from}"), format!("{n}{from}")),
            _ => label(n, total, if cut { "" } else { &from }),
        };
        let yours = label(own_n, own, " of yours");
        let tip = match &next {
            None => "Choose the ones to send again one by one".to_owned(),
            Some(false) => "Leave all out".to_owned(),
            Some(true) if unsent => "Include the rest".to_owned(),
            Some(true) if some_sent => "Include all that weren’t sent".to_owned(),
            Some(true) => "Include all".to_owned(),
        };
        let tip = match cut || short {
            true => format!("{}{from}. {tip}", part_of(n, total)),
            false => tip,
        };
        let own_tip = match own_n {
            0 => "Include all of yours",
            _ => "Leave yours out",
        };
        let threads = (total > 0).then(|| {
            self.group(
                "changes-all-threads",
                some_of(n, total),
                theirs,
                tip,
                cx,
                Self::choose_threads,
            )
            // In the narrowest panel the user's own give way, not the
            // pull request's number.
            .when(!small, |d| d.flex_shrink(1.).min_w_0())
            .when(next.is_none(), |d| d.cursor_default())
        });
        let yours = (own > 0).then(|| {
            self.group(
                "changes-all-own",
                some_of(own_n, own),
                yours,
                own_tip.to_owned(),
                cx,
                Self::choose_own,
            )
            .when(total > 0, |d| d.ml(style::space::S10))
            .when(small, |d| d.flex_shrink(1.).min_w_0())
        });
        let news = (news > 0)
            .then(|| new_mark(format!("{news} new"), style::ty::LABEL).into_any_element());
        // One thing at most, the first that is so.
        let away = away.map(|away| self.away_note(away, cx).into_any_element());
        let beside = away.or(news).or_else(|| {
            let (says, whole) = settled?;
            let whole = SharedString::from(whole);
            let says = div()
                .id("changes-settled")
                .relative()
                .debug_selector(|| "changes-settled".to_owned())
                .children(crate::dev_control::maybe_target(|| "changes-settled"))
                .flex_none()
                .text_color(style::muted())
                .child(
                    div()
                        .child(says)
                        .beside(style::ty::CAPTION, style::ty::LABEL),
                )
                .tooltip_beside(move |_, cx| crate::tooltip::text(whole.clone(), cx));
            Some(says.into_any_element())
        });
        div()
            .id("changes-groups")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .ty(style::ty::LABEL)
            .text_color(style::text2())
            .whitespace_nowrap()
            .child(
                self.lister(cx)
                    .flex_none()
                    .size(style::height::H26)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(style::radius::R6)
                    .tinted_to(style::text())
                    .children(crate::dev_control::maybe_target(|| "changes-tray"))
                    .child(
                        crate::icons::icon(
                            match open {
                                true => crate::icons::Icon::ChevronDown,
                                false => crate::icons::Icon::ChevronUp,
                            },
                            style::icon::I11,
                        )
                        .text_color(style::faint()),
                    ),
            )
            .children(threads)
            .children(yours)
            .children(beside)
    }

    /// The count of comments that opens and closes the list, and how many
    /// of them are out of view while it is closed.
    fn toggle(&self, n: usize, away: &[Away], cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.tray_open;
        let note = (!away.is_empty() && !open).then(|| self.away_note(away, cx));
        self.lister(cx)
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S6)
            .h(style::height::H26)
            .px(style::space::S6)
            .rounded(style::radius::R6)
            .ty(style::ty::LABEL)
            .text_color(style::text2())
            .whitespace_nowrap()
            .tinted_to(style::text())
            .child(
                crate::icons::icon(
                    if open {
                        crate::icons::Icon::ChevronDown
                    } else {
                        crate::icons::Icon::ChevronUp
                    },
                    style::icon::I11,
                )
                .text_color(style::faint()),
            )
            .child(plural(n, "comment", "comments"))
            .children(note)
    }

    /// The button that sends the `n` comments, and says why it can't.
    fn send_button(&self, n: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let sending = self.sending.is_some();
        let goes = self.goes();
        // A new chat without a menu has its agent's name to say.
        let lone = matches!(goes, Some(Goes::New(_))) && self.recipients.offered.chats.is_empty();
        let needs = style::r(if lone { 360. } else { 280. });
        let tight = self.width > px(0.) && self.width < needs.to_pixels(self.rem);
        let label = match sending {
            true => "Sending…".to_owned(),
            false if n == 0 => "Send".to_owned(),
            // The name of the chat they go to needs the room.
            false if tight => format!("Send {n}"),
            false => format!("Send {}", plural(n, "comment", "comments")),
        };
        let editing = self.editing();
        let enabled = n > 0 && goes.is_some() && !sending && !editing;
        let tip = match &goes {
            None => "No agent works in this worktree".to_owned(),
            Some(_) if n == 0 => "No comment is chosen".to_owned(),
            Some(_) if editing => "Save or cancel the comment being edited first".to_owned(),
            Some(goes) => goes.tip(match n {
                1 => "the comment",
                _ => "the comments as one prompt",
            }),
        };
        crate::chat::ui::button(
            "changes-send",
            label,
            crate::chat::ui::Tone::Primary,
            enabled,
        )
        .relative()
        .debug_selector(|| "changes-send".to_owned())
        .children(crate::dev_control::maybe_target(|| "changes-send"))
        .tooltip_beside(move |_, cx| {
            let key = chasm_editor::by_platform!("⌘↵", "Ctrl+↵");
            crate::tooltip::keyed(tip.clone(), enabled.then_some(key), cx)
        })
        .when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.send(cx)))
        })
    }
}
