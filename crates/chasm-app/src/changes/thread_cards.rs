//! The cards of review threads: under the lines they are on, over their
//! file's diff, or in the tray's list.

use chasm_protocol::{ReviewComment, ReviewSide, ThreadOn, ThreadState};
use gpui::{ClickEvent, Div, Stateful};

use super::cited::{Written, author};
use super::sent::Tag;
use super::threads::{At, Thread, Why, was_sent};
use super::*;
use crate::icons::{Icon, icon};
use crate::sheet::check_box;
use crate::sidebar::now_ms;

/// The click on a box that sets a range, as this platform writes it.
const RANGE_CLICK: &str = chasm_editor::by_platform!("⇧-click", "Shift-click");

/// A panel under this width, in the size of the text, has no room in a line
/// for a comment beside where it is, who wrote it and what became of it.
const NARROW_ROWS: f32 = 440.;

/// The height of a card's first line, folded or not, so that nothing in it
/// moves as the card opens.
const HEAD: f32 = 32.;

/// Where what a comment says starts, under its author.
pub(super) const INDENT: f32 = 32.;

/// `5m ago`, or `now`.
pub(super) fn ago(ms: i64, now: i64) -> String {
    match crate::sidebar::ago(ms, now) {
        now if now == "now" => now,
        ago => format!("{ago} ago"),
    }
}

/// A note in a row of `base` text.
pub(super) fn faint_note(text: impl Into<SharedString>, base: style::ty::Type) -> impl IntoElement {
    div()
        .flex_none()
        .text_color(style::faint())
        .child(text.into())
        .beside(style::ty::CAPTION, base)
}

/// That a comment came after the thread was last looked at or sent.
pub(super) fn new_mark(says: impl Into<SharedString>, base: style::ty::Type) -> impl IntoElement {
    div()
        .flex_none()
        .text_color(style::accent())
        .child(says.into())
        .beside(style::ty::CAPTION, base)
}

/// Whether someone else said something new in `thread`.
pub(super) fn has_news(thread: &Thread) -> bool {
    let comments = &thread.told.comments;
    let old = comments.len().saturating_sub(thread.told.new as usize);
    comments[old..].iter().any(|comment| !comment.mine)
}

/// Whether `thread` is new as a whole.
fn all_new(thread: &Thread) -> bool {
    thread.told.new as usize >= thread.told.comments.len() && has_news(thread)
}

/// Who wrote `comment`, and when.
fn byline(comment: &ReviewComment, now: i64) -> Div {
    let who = match comment.mine {
        true => "you".to_owned(),
        false => one_line(author(comment)).into_owned(),
    };
    div()
        .flex()
        .items_center()
        .gap(style::space::S7)
        .min_w_0()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(style::text())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(who),
        )
        .children(comment.bot.then(|| faint_note("bot", style::ty::UI)))
        .children((now > 0).then(|| faint_note(ago(comment.created_ms, now), style::ty::UI)))
}

impl Why {
    fn says(self, file: &str, lines: bool) -> String {
        match (self, lines) {
            (Self::Changed, false) => "Its line has changed here since".into(),
            (Self::Changed, true) => "Its lines have changed here since".into(),
            (Self::FileGone, _) => format!("{file} isn’t here any more"),
            (Self::HeadMissing, _) => {
                "The pull request’s last commit isn’t in this repository".into()
            }
            (Self::BaseMissing, _) => {
                "What the pull request starts from isn’t in this repository".into()
            }
            (Self::Fetching, false) => {
                "Its line is looked for once GitHub has sent its commit".into()
            }
            (Self::Fetching, true) => {
                "Its lines are looked for once GitHub has sent their commit".into()
            }
            (Self::Unread, false) => "Its line couldn’t be looked for".into(),
            (Self::Unread, true) => "Its lines couldn’t be looked for".into(),
            (Self::NotShown, false) => "Its line isn’t shown here".into(),
            (Self::NotShown, true) => "Its lines aren’t shown here".into(),
        }
    }
}

impl ChangesView {
    /// `d`, a press on which leaves the keys with the comment being written if
    /// it has them.
    pub(super) fn keep_keys(&self, d: Div) -> Div {
        let editor = self.editor_focus.clone();
        d.on_any_mouse_down(move |_, window, _| {
            if editor.is_focused(window) {
                window.prevent_default();
            }
        })
    }

    /// A box that has what it stands for go with what is sent, or stay.
    pub(super) fn choice(
        &self,
        id: impl Into<SharedString>,
        of: Marked,
        checked: bool,
        tip: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = id.into();
        let tip = format!("{tip}. {RANGE_CLICK} for a range");
        let choose = move |this: &mut Self, click: &ClickEvent, cx: &mut Context<Self>| {
            this.box_clicked(of, !checked, click.modifiers().shift, cx)
        };
        self.chooser(id.clone(), tip, cx, choose)
            .flex_none()
            .debug_selector(|| id.to_string())
            .child(check_box(checked.into()))
            .children(crate::dev_control::maybe_target(|| id.clone()))
    }

    /// What `choose`s when clicked. Its tooltip, which says what a click
    /// does, goes with the click, and isn't back while the pointer stays:
    /// it would cover what the click did.
    pub(super) fn chooser(
        &self,
        id: SharedString,
        tip: impl Into<SharedString>,
        cx: &mut Context<Self>,
        choose: impl Fn(&mut Self, &ClickEvent, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let tip = tip.into();
        let quiet = self.quiet_tip.as_ref() == Some(&id);
        self.keep_keys(div())
            .id(gpui::ElementId::Name(id.clone()))
            .relative()
            .cursor_pointer()
            .when(!quiet, |d| {
                d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            })
            .when(quiet, |d| {
                d.on_hover(cx.listener(|this, over: &bool, _, cx| {
                    if !over {
                        this.quiet_tip = None;
                        cx.notify();
                    }
                }))
            })
            .on_click(cx.listener(move |this, click, _, cx| {
                cx.stop_propagation();
                this.quiet_tip = Some(id.clone());
                choose(this, click, cx);
            }))
    }

    /// How many comments on the file at `path` go with what is sent next,
    /// the user's own and others', for its row and its header.
    pub(super) fn waiting_on(&self, path: &str) -> Option<Div> {
        let own = self.checked_comments().filter(|c| c.path == path).count();
        let n = own + self.checked_on(path);
        (n > 0).then(|| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .text_color(style::text2())
                .child(icon(Icon::Comment, style::icon::I12).text_color(style::muted()))
                .child(
                    div()
                        .child(n.to_string())
                        .beside(style::ty::CAPTION, style::ty::LABEL),
                )
        })
    }

    /// What became of `thread`, briefly: the tray's bar names the chat, and
    /// the tooltip has it all.
    pub(super) fn thread_tag(&self, thread: &Thread) -> Option<Tag> {
        let changed = self.thread_changed(thread);
        let mut tag = match thread.told.state {
            // An open card says itself that its line changed.
            ThreadState::Open {} if thread.told.checked => return None,
            ThreadState::Open {} => return changed.then(|| Tag::plain("line changed")),
            _ => self.state_tag(&thread.told.state)?,
        };
        let short = match thread.told.state {
            ThreadState::Sent { at_ms, .. } if !changed && !self.narrow_rows() => {
                format!("sent {}", super::sent::when(at_ms))
            }
            _ => self.went_as(&thread.told.state)?.to_owned(),
        };
        tag.short = Some(short);
        if changed {
            tag.before = format!("line changed, {}", tag.before);
            tag.short = tag.short.map(|short| format!("changed, {short}"));
        }
        Some(tag)
    }

    /// The panel is too narrow for all that a row says, in the size of the
    /// text.
    pub(super) fn narrow_rows(&self) -> bool {
        self.width > px(0.) && self.width < style::r(NARROW_ROWS).to_pixels(self.rem)
    }

    pub(super) fn thread_choice(
        &self,
        id: &'static str,
        thread: &Thread,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (key, checked) = (thread.key, thread.told.checked);
        let tip = match checked {
            true => "Leave out",
            false if was_sent(&thread.told) => "Send again",
            false => "Include",
        };
        self.choice(format!("{id}-{key}"), Marked::Thread(key), checked, tip, cx)
    }

    /// The part with comment `n` of the card of the thread `key`, where the
    /// diff has it.
    pub(super) fn thread_card(&self, key: u64, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = self.thread(key) else {
            return div().into_any_element();
        };
        let column = self.thread_column(thread);
        beside(column, self.thread_part(thread, n, cx), cx)
    }

    /// The column of side by side that has what `thread` is about: a file
    /// that is gone is on the old side only.
    pub(super) fn thread_column(&self, thread: &Thread) -> Option<Side> {
        if !self.split_on {
            return None;
        }
        if let At::Lines(_, side) = self.thread_at(thread) {
            return Some(side);
        }
        let gone = (self.file_of(thread)).is_some_and(|file| self.files()[file].status == 'D');
        let old = matches!(&thread.told.on, ThreadOn::Lines(l) if l.side == ReviewSide::Old);
        Some(if gone || old { Side::Old } else { Side::New })
    }

    /// What `thread` says and the code it was written on, under its row in
    /// the list.
    pub(super) fn thread_listed(&self, thread: &Thread, cx: &mut Context<Self>) -> Div {
        let comments = 0..thread.told.comments.len();
        div()
            .relative()
            .pl(style::space::S2)
            .ty(style::ty::UI)
            .whitespace_normal()
            .text_color(style::text2())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press_apart))
            .children(comments.map(|n| {
                let part = match n {
                    0 => div().children(self.thread_place(thread, true)),
                    _ => div().child(self.reply_head(thread, n)),
                };
                let part = part.child(self.thread_said(thread, n, None, true, cx));
                self.with_menu(part, thread, n, true, cx)
            }))
    }

    /// What comment `n` of `thread` says, under who wrote it.
    fn thread_said(
        &self,
        thread: &Thread,
        n: usize,
        column: Option<Side>,
        listed: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .pl(style::r(INDENT))
            .pr(style::space::S12)
            .pb(style::space::S10)
            .child(self.said(thread, n, column, listed, cx))
    }

    /// Who wrote comment `n` of `thread`, which isn't its first.
    fn reply_head(&self, thread: &Thread, n: usize) -> Div {
        let comment = &thread.told.comments[n];
        let news = thread.told.new as usize;
        let new = n + news >= thread.told.comments.len() && !comment.mine && !all_new(thread);
        byline(comment, now_ms())
            .children(new.then(|| new_mark("new", style::ty::UI)))
            .pl(style::r(INDENT))
            .pr(style::space::S12)
            .pt(style::space::S8)
            .pb(style::space::S4)
            .border_t_1()
            .border_color(style::border())
    }

    /// How many parts the card of `thread` is drawn in: one for each
    /// comment, once it is unfolded.
    pub(super) fn thread_parts(&self, thread: &Thread) -> usize {
        match self.thread_unfolded(thread) {
            true => thread.told.comments.len().max(1),
            false => 1,
        }
    }

    fn thread_part(&self, thread: &Thread, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let last = n + 1 >= self.thread_parts(thread);
        let marked = self.marked == Some(Marked::Thread(thread.key));
        let card = bubble_part(n == 0, last, marked)
            .p_0()
            .relative()
            .text_color(style::text2());
        let card = self.with_menu(card, thread, n, false, cx);
        let bar = match marked {
            true => marked_edge(),
            false => style::faint(),
        };
        let edge = |d: Div| edged(d, bar, n == 0, last);
        if !self.thread_unfolded(thread) {
            return self.folded_card(card, bar, thread, cx);
        }
        if n >= thread.told.comments.len() {
            return edge(card.child(self.thread_head(thread, cx))).into_any_element();
        }
        let said = self.thread_said(thread, n, self.thread_column(thread), false, cx);
        if n == 0 {
            let place = self.thread_place(thread, false);
            let head = self.thread_head(thread, cx);
            return edge(card.child(head).children(place).child(said)).into_any_element();
        }
        edge(card.child(self.reply_head(thread, n)).child(said)).into_any_element()
    }

    /// The card of a thread that is done with, in a line: a click anywhere on
    /// it unfolds it.
    fn folded_card(
        &self,
        card: Div,
        bar: gpui::Rgba,
        thread: &Thread,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = thread.key;
        let first = thread.told.comments.first();
        let head = div()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::r(HEAD))
            .px(style::space::S10)
            .child(self.thread_choice("thread-check", thread, cx))
            .children(first.map(|c| byline(c, 0).flex_none().max_w(relative(0.4))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(thread.summary.clone()),
            )
            .children(has_news(thread).then(|| new_mark("new", style::ty::UI)))
            .children(self.card_tag(thread, cx));
        let card = self
            .keep_keys(card.child(head))
            .id(("changes-thread", key as usize))
            .debug_selector(|| format!("thread-head-{key}"))
            .children(crate::dev_control::maybe_target(|| format!("thread-{key}")))
            .cursor_pointer()
            .hover(|d| d.bg(style::mix(style::panel2(), 0.7, style::hover())))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_thread(key, cx)));
        edged(card, bar, true, true).into_any_element()
    }

    fn card_tag(&self, thread: &Thread, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let tag = self.thread_tag(thread)?;
        let id = format!("thread-tag-{}", thread.key);
        Some(self.tag_line(id, tag, style::ty::UI, cx).flex_none())
    }

    /// Over what the first comment of an open card says: who wrote it, and
    /// what to do with the thread.
    fn thread_head(&self, thread: &Thread, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = thread.key;
        let folds = !thread.told.checked;
        let first = thread.told.comments.first();
        let url = first.map(|c| c.url.clone()).filter(|url| !url.is_empty());
        self.keep_keys(div())
            .id(("changes-thread", key as usize))
            .debug_selector(|| format!("thread-head-{key}"))
            .relative()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::r(HEAD))
            .px(style::space::S10)
            .children(crate::dev_control::maybe_target(|| format!("thread-{key}")))
            .child(self.thread_choice("thread-check", thread, cx))
            .when(folds, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_thread(key, cx)))
            })
            .children(first.map(|c| byline(c, now_ms())))
            .children(all_new(thread).then(|| new_mark("new", style::ty::UI)))
            .child(div().flex_1())
            .children(self.card_tag(thread, cx))
            .children(url.map(|url| {
                div()
                    .id(("changes-thread-open", key as usize))
                    .flex_none()
                    .size(style::height::H20)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(style::radius::R5)
                    .cursor_pointer()
                    .hover(|d| d.bg(style::hover()))
                    .tooltip_beside(|_, cx| crate::tooltip::text("Open on GitHub", cx))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::dev_control::open_url(&url, cx);
                    })
                    .child(icon(Icon::ArrowUpRight, style::icon::I12).text_color(style::faint()))
            }))
    }

    /// What `thread` is on, where that isn't the lines over its card.
    fn thread_place(&self, thread: &Thread, listed: bool) -> Option<Div> {
        let note = |text: String| {
            div()
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .child(text)
        };
        let place = div()
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .pl(style::r(INDENT))
            .pr(style::space::S12)
            .pb(style::space::S8);
        let at = self.thread_at(thread);
        let path = one_line(self.thread_path(thread));
        let ThreadOn::Lines(lines) = &thread.told.on else {
            let why = match at {
                At::Top(Some(why)) => format!(". {}", why.says(&path, false)),
                At::Away => format!(". {path} isn’t changed here"),
                _ => String::new(),
            };
            return Some(place.child(note(format!("On the whole file{why}"))));
        };
        let several = Written::of(lines);
        let several = several.first != several.last;
        let why = match at {
            At::Top(why) => why?.says(&path, several),
            At::Away => format!("{path} isn’t changed here"),
            At::Lines(..) | At::Unknown => return None,
        };
        let Some(code) = self.written(thread) else {
            return Some(place.child(note(format!("{why}."))));
        };
        let state = self.card_selection(listed);
        let code = InlineText::new(vec![chasm_ui::inline_text::Segment {
            text: code.into(),
            ..Default::default()
        }])
        // As the diff's lines wrap.
        .hanging(self.ch * 4.)
        .selectable(Some(Select {
            state: state.clone(),
            key: (super::said::body(thread.key, 0), 0),
            color: chasm_ui::theme::Palette::current().selection,
            registry: None,
        }));
        let whole = super::said::body(thread.key, 0)..super::said::body(thread.key + 1, 0);
        Some(
            place
                .child(note(format!("{why}. It was written on:")))
                .child(
                    selectable::part(state, whole)
                        .cursor_text()
                        .px(style::space::S8)
                        .py(style::space::S4)
                        .rounded(style::radius::R6)
                        .border_1()
                        .border_color(style::border())
                        .bg(style::bg())
                        .ty(style::ty::CAPTION.code())
                        .child(code),
                ),
        )
    }
}
