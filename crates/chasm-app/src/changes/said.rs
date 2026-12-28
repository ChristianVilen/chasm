//! What the comments of review threads say, on their cards: selecting it
//! over several of them, showing the rest of a long one, and its look.

use std::collections::BTreeMap;
use std::rc::Rc;

use chasm_markup_view::{MarkupStyle, SelectBody, TableRoom, Tables};
use chasm_protocol::{ReviewSide, ThreadOn};
use chasm_ui::selectable::{Key, SelectionStarted};
use gpui::{Div, Point};
use markup::Document;

use super::cited::Written;
use super::thread_cards::INDENT;
use super::threads::{At, Thread};
use super::*;

/// A thread's comments are the bodies from its key times this on.
const COMMENTS: usize = 1 << 16;

/// Comments shown as cards, and what was chosen in them.
pub(super) struct Said {
    /// Over the text of the cards in the diff, and of those in the list.
    pub in_diff: Entity<TextSelection>,
    pub in_list: Entity<TextSelection>,
    tables: Tables,
    /// The comments shown whole, by GitHub's id.
    pub whole: HashSet<String>,
}

impl Said {
    pub fn new(
        list: &ListState,
        tray: &gpui::ScrollHandle,
        code: &Entity<TextSelection>,
        cx: &mut Context<ChangesView>,
    ) -> Self {
        let in_diff = selection(Scroller::List(list.clone()), cx);
        let in_list = selection(Scroller::Handle(tray.clone()), cx);
        let all = [code, &in_diff, &in_list].map(|s| (*s).clone());
        for of in &all {
            let others: Vec<_> = all.iter().filter(|s| *s != of).cloned().collect();
            cx.subscribe(of, move |this, of, _: &SelectionStarted, cx| {
                for other in &others {
                    other.update(cx, |s, cx| s.clear(cx));
                }
                this.know_part(&of, cx);
            })
            .detach();
        }
        Self {
            in_diff,
            in_list,
            tables: Tables::default(),
            whole: HashSet::new(),
        }
    }
}

/// The body of comment `n` of the thread `key` in a selection.
pub(super) fn body(key: u64, n: usize) -> usize {
    key as usize * COMMENTS + n
}

/// What a comment's menu is for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommentMenu {
    /// What it says, as Markdown.
    pub text: String,
    /// What is selected in its card.
    pub selected: Option<String>,
    /// Its page on GitHub.
    pub url: Option<String>,
    pub only: OnlyThis,
}

/// A comment to send by itself.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OnlyThis {
    pub(super) worktree: WorktreeRef,
    pub(super) of: Marked,
    /// Why it can't be sent now, if it can't.
    pub blocked: Option<&'static str>,
}

impl ChangesView {
    /// What comment `n` of `thread` shows: the start of a long one until it
    /// is asked for more.
    pub(super) fn said_doc<'a>(&self, thread: &'a Thread, n: usize) -> &'a Document {
        let text = &thread.texts[n];
        match self.shown_whole(thread, n) {
            true => text.whole(),
            false => text.short(),
        }
    }

    pub(super) fn shown_whole(&self, thread: &Thread, n: usize) -> bool {
        let id = &thread.told.comments[n].id;
        !thread.texts[n].has_more() || self.said.whole.contains(id)
    }

    /// The code `thread` was written on, where its card shows that.
    pub(super) fn written(&self, thread: &Thread) -> Option<String> {
        let ThreadOn::Lines(lines) = &thread.told.on else {
            return None;
        };
        let shows = matches!(self.thread_at(thread), At::Top(Some(_)) | At::Away);
        let code = Written::of(lines).code;
        (shows && !super::comments::blank(&code)).then(|| code.join("\n"))
    }

    /// Every paragraph of the card of `thread`, also of comments that aren't
    /// drawn. Before those of each comment is one that parts it from the
    /// last, or the first has the code it is on.
    fn paragraphs(&self, thread: &Thread) -> BTreeMap<Key, SharedString> {
        let mut out = BTreeMap::new();
        for n in 0..thread.texts.len() {
            let before = (n == 0).then(|| self.written(thread)).flatten();
            let texts = chasm_markup_view::doc_texts(self.said_doc(thread, n));
            let texts = std::iter::once(before.unwrap_or_default()).chain(texts);
            let body = body(thread.key, n);
            out.extend((texts.enumerate()).map(|(at, text)| ((body, at), text.into())));
        }
        out
    }

    fn selected_thread(&self, of: &Entity<TextSelection>, cx: &App) -> Option<&Thread> {
        let part = of.read(cx).part()?;
        self.thread((part.start / COMMENTS) as u64)
    }

    /// Tells the selection `of`, just started, the text of its whole card.
    fn know_part(&mut self, of: &Entity<TextSelection>, cx: &mut Context<Self>) {
        let Some(texts) = self.selected_thread(of, cx).map(|t| self.paragraphs(t)) else {
            return;
        };
        of.update(cx, |s, _| s.know(texts));
    }

    /// Lets go of what is selected on a card that says something else now.
    pub(super) fn keep_selected(&mut self, cx: &mut Context<Self>) {
        for of in [self.said.in_diff.clone(), self.said.in_list.clone()] {
            if of.read(cx).part().is_none() {
                continue;
            }
            let texts = (self.selected_thread(&of, cx)).map(|t| self.paragraphs(t));
            of.update(cx, |s, cx| s.keep_part(&texts.unwrap_or_default(), cx));
        }
    }

    /// Shows all of comment `n` of the thread `key`, or only its start.
    pub(super) fn show_whole(&mut self, key: u64, n: usize, whole: bool, cx: &mut Context<Self>) {
        let Some(id) = (self.thread(key)).and_then(|t| Some(t.told.comments.get(n)?.id.clone()))
        else {
            return;
        };
        let changed = match whole {
            true => self.said.whole.insert(id),
            false => self.said.whole.remove(&id),
        };
        if !changed {
            return;
        }
        self.keep_writing();
        self.opened = whole.then_some((key, Some(n)));
        let at = (self.items.iter())
            .position(|i| matches!(i, Item::Thread(_, of, m) if (*of, *m) == (key, n)));
        if let Some(at) = at {
            self.list.remeasure_items(at..at + 1);
            // Its end was in view, which is above the view once it is short.
            if !whole && self.list.logical_scroll_top().item_ix == at {
                self.list.scroll_to(ListOffset {
                    item_ix: at,
                    offset_in_item: px(0.),
                });
            }
        } else if whole && self.listed_in_view(key) {
            self.show_listed(Marked::Thread(key));
        }
        self.keep_selected(cx);
        cx.notify();
    }

    /// The width of what a card in `column` says.
    fn said_width(&self, column: Option<Side>) -> Pixels {
        let px_of = |r: gpui::Rems| r.to_pixels(self.rem);
        let room = match column {
            Some(_) => self.width / 2.,
            None => self.width,
        };
        let card = room - px_of(style::space::S10) - px_of(style::space::S12);
        let card = card.min(px_of(style::r(CARD)));
        card - px(2.) - px_of(style::r(INDENT)) - px_of(style::space::S12)
    }

    /// What comment `n` of `thread` says, on a card in `column` of the diff
    /// or, with `listed`, in the list.
    pub(super) fn said(
        &self,
        thread: &Thread,
        n: usize,
        column: Option<Side>,
        listed: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = thread.key;
        let state = self.card_selection(listed);
        let width = self.said_width(column);
        let room = (width > px(0.)).then_some(TableRoom {
            column: width,
            pane: width,
        });
        self.said.tables.set_room(room);
        let more = thread.texts[n].has_more().then(|| {
            let whole = self.shown_whole(thread, n);
            let text = &thread.texts[n];
            let stay = whole
                && text.has_details()
                && !super::cited::with_details(&thread.told.comments[n], text);
            let unsent = stay.then(|| {
                div()
                    .text_color(style::faint())
                    .child("Parts folded on GitHub aren’t sent")
            });
            let row = div()
                .flex()
                .flex_wrap()
                .gap_x(style::space::S12)
                .pt(style::space::S4);
            row.child(
                self.keep_keys(div())
                    .id(gpui::ElementId::Name(format!("show-more-{key}-{n}").into()))
                    .relative()
                    .debug_selector(|| format!("show-more-{key}-{n}"))
                    .children(crate::dev_control::maybe_target(|| {
                        format!("show-more-{key}-{n}")
                    }))
                    .cursor_pointer()
                    .text_color(style::accent())
                    .hover(|d| d.underline())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.show_whole(key, n, !whole, cx);
                    }))
                    .child(if whole { "Show less" } else { "Show more" }),
            )
            .children(unsent)
        });
        div()
            .child(
                selectable::part(state, body(key, 0)..body(key + 1, 0))
                    .cursor_text()
                    .child(chasm_markup_view::render(
                        self.said_doc(thread, n),
                        &self.said_markup(thread, cx),
                        SharedString::from(format!("changes-thread-{key}-{n}")),
                        Some(SelectBody {
                            state: state.clone(),
                            body: body(key, n),
                            color: chasm_ui::theme::Palette::current().selection,
                            registry: None,
                        }),
                    )),
            )
            .children(more)
    }

    pub(super) fn card_selection(&self, listed: bool) -> &Entity<TextSelection> {
        match listed {
            true => &self.said.in_list,
            false => &self.said.in_diff,
        }
    }

    /// The look of what the comments of `thread` say. Their links tell their
    /// address, as the agent gets it.
    fn said_markup(&self, thread: &Thread, cx: &App) -> MarkupStyle {
        let zoom = chasm_ui::theme::zoom(cx);
        let tint = |sign| diff::tint(sign).0.into();
        let removed: Rc<[SharedString]> = match &thread.told.on {
            ThreadOn::Lines(lines) if lines.side == ReviewSide::New => {
                let code = Written::of(lines).code.into_iter();
                code.map(|l| (l.get(1..).map(str::to_owned).unwrap_or(l)).into())
                    .collect()
            }
            _ => Rc::new([]),
        };
        MarkupStyle {
            web_link: self.web_links.clone(),
            code_wraps: true,
            code_border: Some(style::border().into()),
            tables: Some(style::table_tools(self.said.tables.clone(), zoom)),
            suggestion: chasm_markup_view::Suggestion {
                removed,
                removed_background: tint(diff::Sign::Removed),
                added_background: tint(diff::Sign::Added),
            },
            ..style::review_markup(zoom)
        }
    }

    /// Has a press on `d` make `thread` the one the keys act on, and a right
    /// click also open the menu of its comment `n`.
    pub(super) fn with_menu<E: InteractiveElement>(
        &self,
        d: E,
        thread: &Thread,
        n: usize,
        listed: bool,
        cx: &mut Context<Self>,
    ) -> E {
        let key = thread.key;
        // Text that can be selected keeps a press from what it is in.
        let d = d.capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
            this.mark_pressed(Marked::Thread(key), listed, cx);
        }));
        let Some(comment) = thread.told.comments.get(n) else {
            return d;
        };
        let text = thread.texts[n].clone();
        let url = Some(comment.url.clone()).filter(|url| !url.is_empty());
        d.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                let state = this.card_selection(listed).clone();
                let selected = (this.selected_thread(&state, cx))
                    .filter(|t| t.key == key)
                    .map(|_| state.read(cx).selected_text())
                    .filter(|text| !text.is_empty());
                let text = text.markdown(true).trim().to_owned();
                let of = Marked::Thread(key);
                this.open_comment_menu(of, text, selected, url.clone(), event.position, window, cx);
            }),
        )
    }

    /// As [`Self::with_menu`], for the user's own `comment`.
    pub(super) fn with_own_menu<E: InteractiveElement>(
        &self,
        d: E,
        comment: &Comment,
        cx: &mut Context<Self>,
    ) -> E {
        let (of, text) = (Marked::Own(comment.id), comment.text.clone());
        d.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| this.mark_pressed(of, false, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.mark_pressed(of, false, cx);
                this.open_comment_menu(of, text.clone(), None, None, event.position, window, cx);
            }),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_comment_menu(
        &mut self,
        of: Marked,
        text: String,
        selected: Option<String>,
        url: Option<String>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.worktree.clone() else {
            return;
        };
        cx.stop_propagation();
        // The menu gives the keys back to who has them now.
        self.take_keys(window, cx);
        let blocked = self.one_blocked(of);
        let menu = CommentMenu {
            text,
            selected,
            url,
            only: OnlyThis {
                worktree,
                of,
                blocked,
            },
        };
        cx.emit(ChangesEvent::CommentMenu(Box::new(menu), at));
    }
}
